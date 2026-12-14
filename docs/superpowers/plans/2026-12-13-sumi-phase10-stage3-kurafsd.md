# Sumi Phase 10, Stage 3 (kurafsd: homes, settings and accounts on a Kura disk) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `kurafsd` serves `/home` (one Kura volume per home), `/etc` and `/var` from the Kura pool on `blk0` with F1 word for word. `accountd` keeps its record in its own storage and writes public copies to `/etc`. A home file, a new account and the timezone all survive a reboot.

**Architecture:** Four parts and a docs task.
- **A** prepares the ground. The create-with-mode and `u64` directory-cursor protocol change lands across every user in one task. `virtio-blk` refuses writes on a read-only connection. Every boot gets a Kura disk in place of the 4 MiB `SUMI` disk, and `cargo xtask run` keeps one. A service's reserve can outlive its restarts.
- **B** builds `kurafsd`:
  - a host-tested `no_std` crate, `crates/sumi-kurafs-serve`, holding the tree over a `Pool`: paths, F1 (the one `check` of `sumi-ramfs`), homes as volumes, commit policy;
  - the std service `user-std/kurafsd`: the block adapter, the RAM fallback and the wire.
  
  It serves the `kura` test boot first, then takes `/home` from `ramfsd`, which keeps `/tmp`.
- **C** adds service storage (§10.1): `accountd`'s record, `/etc` copies, xtask's seed. It moves the readers of `/boot/etc` and adds the two-boot login test.

**Tech Stack:**
- Rust 1.98 (workspace toolchain).
- `sumi-kurafs-serve` is `no_std` + `alloc` (deps: `sumi-kurafs`, `sumi-ramfs`, `sumi-proto`) and is host-tested on `sumi_kurafs::sim::SimDisk`.
- `kurafsd` and `kurafstest` are `user-std` programs (std, `sumi-rt`'s `serve`).
- xtask is host `std`.

**Spec:** `docs/superpowers/specs/2026-12-11-sumi-phase10-kurafs-design.md`. Sections used:
- §5.1 (volumes, `/home`), §5.3 (5 s commits, fsync), §5.4 (`u64` cookies), §6.3 (the memory rule);
- §7.1, §7.2, §7.4 (kurafsd, the protocol's additions, restarts);
- §10.1 (service storage), §10.2 (accounts), §16 (tests), §17 (K5–K9), §19 (stage 3);
- §21 items 3, 5, 7, 8, 11 and §23.

Carried rules:
- items 30 and 47 from the stage 2 plan's "Carried to stage 3" (`docs/superpowers/plans/2026-12-13-sumi-phase10-stage2-kura-disk.md`);
- items 55 and 58 from the stage 1 plan's "Minors left".

The owner approved this stage's picks on 2026-12-13 ("Okay build stage 3"). They are restated under "Part decisions".

## Global Constraints

- **Standing rules.**
  - Never push, never merge.
  - `--offline` on every cargo command.
  - Never read, print or copy `conf/accounts.local` or `conf/doom.local`. xtask's code reads them, and you never do.
  - Never `git stash`. Never touch another worktree.
  - Work only in `.worktrees/phase10-stage3` (branch `phase10-stage3`).
  - Stage files by explicit path.
  - Commits end with the co-author trailer of the model that wrote them.
- **Formatting.** `cargo fmt -p <package>` for each root-workspace package you touched, never at the root. For `user-std` packages: `cargo fmt --manifest-path user-std/Cargo.toml -p <package>`. For xtask: `rustfmt --edition 2024 <file>` on the files you edited, never `cargo fmt -p xtask` (R45).
- **`cargo xtask`.** Before every run, `pgrep -x xtask`. If one is running, wait. If it is still running after 30 minutes, report BLOCKED.
  - One full `cargo xtask test` per task that changes boot behaviour or xtask. A boot task may show its RED with `cargo xtask test --boots` (R35).
  - Three full runs only at stage close, on the final tree, after the final review's fix wave (R48).
- **Test commands.**
  - Root-workspace host crates: `cargo test -p <crate> --offline`.
  - `user-std` host tests: `cargo test --offline --manifest-path user-std/Cargo.toml --target-dir target/user-std-host -p <package>`.
  - Clippy: `cargo clippy -p <package> --offline --no-deps -- -D warnings` for root packages (R44); `user-std` packages through xtask's build.
- **Every new test is seen failing once (RED) before it passes.** The task report quotes the failure. A boot test's RED is its script failing before the code exists.
- **K8 for new host crates.** `sumi-kurafs-serve` denies `clippy::indexing_slicing` outside tests (`#![cfg_attr(not(test), deny(clippy::indexing_slicing))]`). A disk's contents never panic it: every library `Error` becomes a status.
- **Names and gates.**
  - Never gate an action on uid 0: a volume's owner is a property of the volume, and F1 has no root exception.
  - Services get descriptive names.
  - Every new path goes into `docs/hierarchy.md` before code uses it (Task 15 records them, and the task that first uses a path adds its row).
- **Paces.** Only Critical and Important review findings block a task. Minors go to "Minors left".

### Fixed names and numbers (used verbatim)

**Crates and programs**
- **Logic crate:** `crates/sumi-kurafs-serve` (lib `sumi_kurafs_serve`). Add it to the root `Cargo.toml`'s `members` and `default-members`.
- **Service:** `user-std/kurafsd`, binary `kurafsd`, placed `Where::Boot` at `bin/kurafsd` in the Normal, Login, Doom and Kura ramdisks.
- **Test client:** `user-std/kurafstest`, binary `kurafstest`, Kura ramdisk only. It replaces `user/testprogs/src/bin/kuratest.rs`, which Task 8 removes.

**Protocol (Task 1)**
- `dir::Open { flags: u32, mode: u16, path, on_behalf_of }`. `mode` is encoded after `flags`, as a `u16`, and is read only with `CREATE`.
- `CREATE_MODE_BITS: u16 = 0o777`: the bits a create keeps. Files may not be made sticky, set-id or anything else.
- `dir::ReadDir { cursor: u64 }` and `dir::ReadDirReply { next_cursor: u64, entries }`. A `next_cursor` of 0 still means the end.
- `sumi_proto::CROSS_DEVICE: Status = -112`. `std` maps it to `CrossesDevices`, and `sumi-posix` to `EXDEV`.

**Disks (Task 3)**
- Every boot's disk is a fresh Kura disk of `KURA_DISK_BYTES` (64 MiB, 131 072 sectors), `disk.img` in the boot's directory.
- `cargo xtask run`'s kept disk is `RUN_DISK = "run/disk.img"`, relative to the main checkout. The main checkout is the parent of `git rev-parse --git-common-dir`.
  - Size `RUN_DISK_BYTES: u64 = 256 << 20`, sparse.
  - Lock file `run/disk.img.lock`, taken as `lock_esp` takes the ESP's lock.
  - A disk that does not open as a Kura pool is renamed `run/disk.img.old` (replacing an older one; changed by the final fix wave, T3-m2: only a disk that is no Kura disk of this version is renamed, never over an existing `.old`, and any other open failure leaves the disk as it is), and the message `xtask: run/disk.img is no Kura disk of this version ({why}); kept as run/disk.img.old, made a new one` is printed.
  - Add `/run/` to `.gitignore`.
- New pools get, besides stage 2's system volumes, these directories, each `0/0/0o755`:
  - in volume `var`: `log`, `state`, `private`;
  - in volume `etc`: nothing more (Task 12 seeds its files).

**Service storage and accounts (Tasks 11, 12)**
- Volume `service/NAME`, `VolumeKind::Service`, root `Owner { uid: 0, gid: 0, mode: 0o700 }`. Every service runs as uid 0 today; the uid is the service's identity, not a privilege.
- `accountd`'s storage files are `passwd`, `group`, `hashes`, `retired`, each `0/0/0o600`.
  - A change goes through `NAME.new` files and the empty marker `new.ready` (decision C4).
- Public copies `/etc/passwd`, `/etc/group`: `0/0/0o644`. xtask also seeds `/etc/console.conf` (`0/0/0o644`) from the image's `console.conf`.
- Config key `storage = own`, services only, `init`'s direct children only.
  - The node path is `STORAGE_NODE: &str = "/admin/kurafs-storage"`.
  - The view path is `STORAGE_VIEW_PREFIX: &str = "/var/private/"` + node name.
  - Request `sumi_proto::storage::OPEN_STORAGE: u32 = 0x1100`, body `OpenStorage { name: &str }` (a node name, `[a-z0-9-]{1,32}`), carrying one handle: the server end of the new node connection. It is answered by a bare status.
  - The wait is `STORAGE_WAIT_NS: u64 = 10_000_000_000`.
- Config key `keep_reserve = yes` (Task 4), services only, needs a `reserve_frames` or `reserve_kernel_bytes` in `limits`.
- `CODE_AUTHORITY_HOLDERS: &[&str] = &["ramfsd", "kurafsd"]` (sumi-config, Task 10).

**`kurafsd`'s numbers**
- `COMMIT_INTERVAL_NS: u64 = 5_000_000_000`: commit when the pool has changes older than this.
- `BATCH_OPS: u32 = 64`: commit after this many changing calls since the last commit (item 55: below the about 190 that `RESERVE_PER_OP` allows on 64 MiB, and below the half of that on a 32 MiB pool).
- `DIRTY_COMMIT_BLOCKS: u64 = 2048`: commit once `Pool::dirty_blocks()` reaches it (8 MiB held in memory).
- `OPENS_PER_APP: usize = 256` (Task 9).
- `CONN_COST_MAX: usize = 2048` bytes of heap per open connection (Task 9's measurement bound).
- `RAM_POOL_BYTES: u64 = 64 << 20` (the fallback).
- `BLK_WAIT_NS: u64 = 5_000_000_000`: how long `kurafsd` waits for `/dev/blk0`.
- Clock: `/dev/rtc0` waited for up to 2 s, as `ramfsd` does (`SystemTime`).
- `kurafsd`'s config, shipped (`user/conf/services.conf`) and login (`user/testconf/login.conf`):
  ```
  [service kurafsd]
  parent = init
  program = /boot/bin/kurafsd
  restart = always
  keep_reserve = yes
  grants = code_authority
  ns = /boot /dev
  publish = home:/home etc:/etc var:/var admin:/admin/homes storage:/admin/kurafs-storage
  limits = frames:32768 max_priority:16 reserve_frames:2048 reserve_kernel_bytes:2M
  ```
  It is placed after `devd` and `sysfsd` and before `accountd`. Until Task 11 serves the `storage` node, the `publish` line leaves out `storage:/admin/kurafs-storage` (Task 8's `kura.conf` and Task 10's configurations), and Task 11 adds it.

**`kurafsd`'s lines** (tag `kurafsd`)
- `pool on blk0 at commit {n}`
- `no pool on blk0 ({why}); serving a pool in RAM, lost at every start`
- `{h} homes ({m} made)`
- `storage for {name} opened`
- `commit {n} failed: {error}`
- `stopping after commit {n} (test)` (Task 8's test argument `exit_after_commit N`)

**`accountd`'s line**
- `{n} users, {m} groups ({from})`, where `{from}` is one of `from storage`, `from /boot, written to storage` or `from /boot, no storage`.

## Review Focus

The five things a person will meet that no task's main tests aim at. Each has its test in the task named.

1. **A file made private is never public, not even for a moment.** `open(O_CREAT, 0600)` in C, or `OpenOptionsExt::mode(0o600)` in Rust, gives a file that is `0600` from its first instant. Today it is created `0644` and then `SetMode` is sent. Task 1:
   - `create_carries_its_mode` (sumi-ramfs);
   - `open_sends_the_mode_in_the_create` (sumi-posix: one `Open` with the mode, no `SetMode` after it).
   
   Task 6: `create_carries_its_mode` on Kura.
2. **QEMU killed seconds after work:** everything synced is there, work left unsynced is at most 5 s old, and the pool checks clean on the Mac. Task 8: the `kura` boot's two boots, with `uncommitted` absent, and the host check.
3. **`kurafsd` dies in the middle of a session.** A program's open file answers an error and does not hang. A new open works once `kurafsd` is back, everything committed before is there, and the restart had its reserve. Task 8: `exit_after_commit 2` in `kura.conf`, `kurafstest`'s `restart_seen` step, and the supervisor's held-reserve line once only.
4. **The disk fills up.** A write past the room answers `NO_SPACE` after one commit and retry. The pool is not failed, and removing a file gives the room back after the next commit. Task 7: `a_full_pool_answers_no_space_and_recovers`, `a_retry_may_be_refused_while_others_hold_the_room` (items 55, 58).
5. **A user removed with `userdel -r` and added again under the same name** gets a home with only the skeleton, never the old files. Task 7: `a_home_made_again_holds_only_the_skeleton`.

Assumptions a reviewer should look at:
- `kurafsd` is the only writer of the pool. `devdemo` and `selftest` read `blk0` only, and `selftest` writes only sector 100, inside the GPT gap: the partition starts at 1 MiB, sector 2048.
- A timer commit may fall between any two requests (decision C4 is built on that).

---

## Part decisions

The owner's picks restated (2026-12-13), then the points that were mine to decide, each with its reason. Spec points marked [proposal] or [builder] that this stage settles are listed last.

### Owner's picks (binding)

**A, kurafsd**
- A new std service serving `/home` with one volume per home and F1 word for word.
- `MAKE_HOME`/`REMOVE_HOME` move to `kurafsd`'s admin node under §10.2's rules. The snapshot clause is trivially true, since no snapshots exist yet.
- `RENAME` is atomic within a volume and `CROSS_DEVICE` across volumes.
- `SET_TIMES` is served.
- A restart reopens the last commit.
- Stable stat ids.

**B, §21 items**
- 3: write flag on `virtio-blk`.
- 5: create carries its mode.
- 7: allowance from a measurement, ≥ 256.
- 8: persistent reserved parent job.

**C, storage and accounts**
- `storage = own`, the node `storage:/admin/kurafs-storage` in `init`'s view only, the start handle `storage`, and the binding at `/var/private/NAME`.
- `accountd`'s record in its storage, written then fsynced before answering.
- Copies `/etc/passwd` and `/etc/group`, `0644`.
- xtask seeds the storage and `/etc/console.conf`.
- `logind`'s timezone from `/etc/console.conf`, else `/boot/etc/console.conf`.
- `/boot/etc/passwd` readers move.

**D, carried rules**
- Items 30, 47, 55 and 58, as written in the earlier plans.

**Disks**
- `run/disk.img` kept, 256 MiB.
- Test boots each get a fresh 64 MiB disk, and the `SUMI` disk is retired.

**Scope**
- `kurafsd` publishes `/home`, `/etc` and `/var` only.
- Not in stage 3: links, CLONE, INTEGRITY, VERSIONS, snapshots, the `kura` tool, frozen versions, GET_SLICE.

### The no-pool fallback (owner question; recommendation built)

**Recommendation:**
- When `blk0` holds no Kura pool (or no `blk0` appears within `BLK_WAIT_NS`), `kurafsd` formats a 64 MiB pool in RAM: a `MemDisk` over a mapped memory object, whose pages fill on touch.
- On it, it makes stage 2's system volumes and the homes from `/boot/etc/passwd`, logs the `no pool` line, and serves `/home`, `/etc` and `/var` from it as usual.
- `ramfsd` serves `/tmp` only, always.

**Why not `ramfsd` serving `/home`, as the pick says:**
- Publication is static configuration (`publish =` binds before the child runs), so `ramfsd` and `kurafsd` cannot both publish `home:/home`, and `sumi-config` refuses overlapping publish paths.
- Views keep only what exists when derived (ruling H2), so `logind`'s, `privd`'s and `accountd`'s `/etc` would be `NOT_FOUND` at start on a disk without a pool.

The RAM pool keeps the pick's intent: the system boots, `/home` works and is lost at every start, and a log line says so. It costs one memory-disk type instead of a second backend, and `ramfsd` loses all its home code.

If the owner wants `ramfsd`'s `/home` literally, the price is a second `home` publication behind a supervisor switch, plus an `/etc` that is sometimes missing.

### Part A decisions

- **One protocol task (Task 1).** `Open` gains `mode`, `ReadDir` widens to `u64`, and `CROSS_DEVICE` is added, in one commit across every user. This is the plan rule "a protocol change lands across all its users in one task".
  - The users: `sumi-proto`; `nsd`'s forward (`sumi-ns` server.rs keeps the `mode` when it builds the forwarded `Open`); `sumi-rt::ns`; `sumi-bootfs`; `sumi-ramfs`/`ramfsd`; `testprogs`' `ns_rules`; the std overlay (`ns.rs`, `fs.rs`, `os/sumi/fs.rs`); `sumi-posix`.
  - `std` sends `0o644` unless `OpenOptionsExt::mode` is set, so today's files are unchanged. *Why `0o644` and not `0o666 & !umask`:* std on Sumi has no umask (fs.rs module docs), and the server's `0o644` is what every program sees today.
  - `sumi-posix` sends `mode & !umask & 0o777` in the `Open` and no longer sends `SetMode` after an exclusive create (`created()` goes). *Why:* the old two-step was the window Review Focus 1 names.
  - Servers keep `mode & CREATE_MODE_BITS`.
- **Widening the cursor now.** Kura's cookies are `u64` (§5.4), and the cursor is on the wire, so it changes with the open. `ramfsd` and `nsd` simply keep their `u32` values in the `u64`.
- **Item 3 (Task 2).**
  - `sumi_blk::Blk` records per client whether its open had `dir::WRITE`, and answers `block::WRITE` (and `ATTACH_VMO` stays allowed) from a client without it with `ACCESS_DENIED`.
  - `virtio-blk` declares `open_flags() = NODE | DIRECTORY | WRITE`.
  - Writers open with `WRITE`: `kuratest` until Task 8, `kurafsd`, and `selftest`'s write case.
  - *Why per connection:* `BLK_MAX_CLIENTS = 8` readers stay possible while one writer holds the disk.
- **Retiring the `SUMI` disk (Task 3).**
  - Every boot gets `kura::make_image(.., KURA_DISK_BYTES, true, now)`.
  - `devdemo` logs `blk0: {n} sectors, sector 1 "EFI PART"`.
  - `selftest` checks the GPT signature in sector 1 and keeps its flush write at sector 100 (in the gap before the partition).
  - xtask's `write_disk`, `DISK_BYTES` and the `SUMI` sector pattern go.
  - *Why:* every boot will run `kurafsd` by Task 10, and one disk kind keeps the test harness simple.
- **The kept run disk (Task 3).**
  - It is made on first `cargo xtask run` with `kura::make_image`, and seeded from Task 12 on.
  - It is renamed `.old`, never deleted, when it does not open.
  - *Why the main checkout:* worktrees come and go, and the owner's files on it should not.
- **Item 8 (Task 4).** `keep_reserve = yes` makes the supervisor create, once per node, a **held job** below its own job with the node's limits (caps and reserves) and `JOB_NEW_APP`. Each start then makes the instance job below the held job, with the same caps, no reserve and no new app.
  - The held job lives in `Children` as long as the supervisor does.
  - *Why:* J9 claims a child's reserve at its parent, so a reserve made per instance is given back at each exit and must be found again at restart under memory pressure. logind's slots already use this shape.
  - The instance shares the held job's app, so a restarted `kurafsd` is the same app to `nsd`. That is harmless: its old connections are gone with its process.

### Part B decisions

- **The split.** `crates/sumi-kurafs-serve` holds everything that does not touch a system call: `Fs<D: Disk>` (paths, F1, volumes, homes, `/home` listing, stat ids, commit policy, status mapping).
  - `user-std/kurafsd` holds the wire (`sumi_rt::serve::Handler`), the block adapter, the memory disk, the clock and the timer.
  - *Why:* `sumi-ramfs`/`ramfsd` proved the shape, and F1's tests run on the host in seconds.
- **F1 word for word (K6).**
  - `sumi_ramfs::check(uid, groups, &Inode, want)` becomes a thin wrapper over a new `sumi_ramfs::check_mode(uid: u32, groups: &[u32], owner: u32, group: u32, mode: u16, want: u16) -> bool`, which `sumi-kurafs-serve` calls.
  - `Who`, `NOBODY`, `HOME_MODE`, `SKEL_DIR_MODE`, `CREATE_MODE` and `heap_room` are used from `sumi-ramfs` too.
  - *Why:* one rule, one owner. Copying it would let the two drift.
  - The F1 tests of `crates/sumi-ramfs/src/tests.rs` are carried scenario by scenario into `crates/sumi-kurafs-serve/src/tests/f1.rs` with the same names and expectations (Task 6 lists them).
- **`/home` is a listing, not a volume.**
  - `Node::Homes` lists the volumes named `home/<name>` (one component) in name order. Its cookie is index + 1.
  - It is `0/0/0o755` to `check_mode`.
  - Opening `/home/NAME` enters that volume's root.
  - Making or removing a name directly in `/home` is `ACCESS_DENIED` for everyone. Only `MAKE_HOME`/`REMOVE_HOME` change it.
  - *Why:* §5.1; a directory that is the union of volumes needs no object of its own.
- **Rename.** Within one volume it is `Pool::rename`. When the two names fall in different volumes, or one of them is in `/home` itself, the answer is `CROSS_DEVICE` and nothing changes. `std`'s rename opens the deepest common directory (`/home` for two homes), so `kurafsd` sees both paths.
- **Stable stat ids.**
  - `file_id` = the object id.
  - `service_id` = the pool UUID's first 8 bytes (little-endian) XOR (volume id << 32). `/home` itself uses volume id 0.
  - *Why:* stable across restarts and reboots, and distinct per volume, so tools that compare `(dev, ino)` stay correct.
- **Commit cadence (§5.3).** A commit happens when any of these holds:
  - the oldest uncommitted change is `COMMIT_INTERVAL_NS` old (a timer armed at the first change after a commit);
  - `BATCH_OPS` changing calls since the last commit;
  - `Pool::dirty_blocks() >= DIRTY_COMMIT_BLOCKS`;
  - a `SYNC`.
  
  How `SYNC` works:
  - `SYNC` on a file connection (std's `sync_all`/`sync_data`) commits if anything changed since the last commit, and answers at once otherwise.
  - Syncs pending together share one commit: `kurafsd` drains its port (as `accountd` does, `DRAIN`) before it commits, and answers every sync drained with that commit's result.
  - A failed commit answers `IO` to the syncs, logs `commit {n} failed`, and leaves the pool failed (library rule), so every later request answers `IO`.
  - *Why a batch bound:* item 55's reservation runs out after about 190 calls on 64 MiB.
- **Items 55 and 58.**
  - Every changing call goes through `Fs::with_room`. On `Error::NoSpace` it commits once and calls again.
  - A second `NoSpace` is answered `NO_SPACE`, and so is a retry refused because others' reservations hold the room (58). The pool is not failed.
- **Item 30 (Task 5, library).**
  - On an occupied object id, `create` moves `next_obj` past the highest object id in the volume tree (one lookup at the tree's end), records `Event::NextObjMoved { vol, from, to }`, and still refuses with `Damaged`.
  - The check reports `next_obj <= max obj` as a new `Report` field, `next_obj_behind: u64` (the volumes found so).
- **Item 47 (Task 8).**
  - The block adapter treats a request that gets no reply within `BLK_REQUEST_NS: u64 = 5_000_000_000`, and a peer-closed connection, as `DiskError::Gone`.
  - After a timeout it detaches the VMO and attaches a fresh one before any further request, so a late completion cannot land in the next request's buffer.
  - `Gone` fails the pool (library rule). `kurafsd` logs it and exits with code 5, and `restart = always` reopens the last commit (§7.4).
- **The memory rule (§6.3).**
  - `kurafsd` calls `sumi_ramfs::heap_room()` before each open and each request `sumi_ramfs::needs_heap_room` names, and answers `NO_SPACE` when it fails.
  - `GET_SNAPSHOT` and `WRITE` up to 64 KiB fit the probe, as for `ramfsd`.
- **Snapshots of home files.**
  - `kurafsd` holds the code authority and answers `GET_SNAPSHOT` as `ramfsd` does: a copy into a new memory object, frozen with `vmo_freeze`, only with the execute bit (`snapshot_allowed`).
  - `sumi-config` allows `code_authority` for exactly `ramfsd` and `kurafsd` (§7.1).
  - *Why:* the fude boot runs a program copied into `~` (`x3`). Without this it breaks, and stage 4's frozen versions replace the copy.
  - `GET_VMO` and `GET_SLICE` answer `UNSUPPORTED`.
- **Homes on Kura.** `make_home(name, uid, gid, skel, again, now)`:
  1. `EXISTS` if `home/NAME` is there.
  2. Unless `again`, `EXISTS` if `uid` owns any object in any `File` volume. The scan walks every `File` volume and skips `Service` and `Sealed` ones; `/tmp` is `ramfsd`'s and is not asked.
  3. Then it makes the volume (`VolumeKind::File`, root `uid/gid/HOME_MODE`) and the skeleton.
  
  `remove_home` keeps 7.6's rules (`NOT_FOUND`, `ACCESS_DENIED` for another owner, `NOT_EMPTY` unless skeleton-only without `recursive`) and removes the volume.
  - *Why not ask `/tmp`:* `accountd`'s retired set is kept across reboots from Task 12, so a uid is never given twice and a new uid cannot own files in `/tmp`.
  - *Cost:* a full walk per `useradd`. That is fine at this size, and it goes into "Minors left" for large pools.
- **Homes at start.** `kurafsd` makes, with `again = true`, every missing home of root and of each uid ≥ 1000 found in the `etc` volume's `passwd`, or in `/boot/etc/passwd` when that file is not there. It uses the skeleton from `/boot/share/skel`. It reads its own pool directly, since `accountd` starts after it.
- **The admin node keeps its path.** The homes node is published at `/admin/homes` with the homes protocol unchanged. *Why:* `privd`'s view and code stay as they are; only the server behind the path changes. `/admin/kurafs` waits for the `kura` tool (stage 5).
- **A restart (§7.4).** `kurafsd` opens the pool read-write at its last commit. Clients' connections die with its process (`PEER_CLOSED`), and the supervisor binds the published nodes again. `restart = always`.
- **Item 7 (Task 9).**
  - `sumi_ns::admission::Admission::with_cap(per_app)` and `sumi_rt::serve::Server::with_allowance(port, outgoing, per_app)` make the cap configurable. The defaults stay `CONNECTIONS_PER_APP` (64), so `ramfsd` is unchanged.
  - **The measurement:** a host test in `user-std/kurafsd` counts the heap one open connection costs `kurafsd` (its `Conn`, the server's per-connection entries, the admission entry) with a counting allocator, and asserts `≤ CONN_COST_MAX`.
  - **The bound:** a `const` assertion `OPENS_PER_APP * CONN_COST_MAX * 64 <= 32768 * 4096 / 4` (64 apps at the full allowance stay within a quarter of `kurafsd`'s frames cap). The channel's kernel memory is its creator's, not `kurafsd`'s.
  - **The boot:** `kurafstest` holds 256 opens at once, and the 257th is refused with the admission status while `kurafsd` keeps serving.
  - *Why 256:* the owner's floor, and the measurement shows it fits.
- **The test mount first.** Task 8 runs `kurafsd` only in the `kura` boot (`kura.conf`: `devd`, `kurafsd`, `kurafstest`), where no `ramfsd` exists. Task 10 then switches the shipped and login configurations.

### Part C decisions

- **C1. How the storage reaches the service.**
  - When `init` starts a node with `storage = own`, its `start_steps`:
    1. opens `STORAGE_NODE` in its own view once (`Ctx.storage`, a directory connection, kept);
    2. makes a channel and sends `OpenStorage { name }` with the server end, waiting at most `STORAGE_WAIT_NS`;
    3. passes the client end to `ns::derive` as an `add` at `/var/private/NAME`;
    4. opens `/var/private/NAME` through the derived view as a directory connection and hands it over as the start handle `storage`.
  - `kurafsd` answers `OpenStorage` by making `service/NAME` if it is missing. It then serves the end through `Server::adopt_node`, as a node connection whose opens' `on_behalf_of` is trusted.
  - *Why an add and not a bind:* a child cannot bind in its own view (views are derived by the parent), and a bind through a scope would show the path to every view that keeps `/var`. Derive's `add` is per view, which is §10.1 point 3.
  - *Why `adopt_node` is safe:* the storage node's other end is only in `init`'s view (sumi-config enforces this), and `init` is in the trusted base (trust assumption 18 already names it for the code authority). Ruling K1 ("`NODE` opens only on `outgoing`") stands: no `NODE` open is added.
- **C2. `sumi-config`'s rules for storage.** `storage = own` is refused:
  - on a node that is not `init`'s direct child;
  - on a supervisor or a driver;
  - when no earlier node publishes `storage:` at `STORAGE_NODE`;
  - when anything else is given after `own` (a size is not built: "Minors left").
  
  Any node whose `ns` keeps `STORAGE_NODE`, `/admin` or `/` is refused. A node with `storage` may not keep `/var` or a path inside it, because the add would be inside a kept path (`BadPath` at derive).
- **C3. The start order.** In the shipped and login configurations: `devd`, `dispd`, `logscreen`, `sysfsd`, `kurafsd`, `accountd`, `ramfsd`, `logind`, `privd`, …
  - *Why:* `kurafsd` needs `/dev/blk0` (`devd`) and must answer `accountd`'s storage (§10.1 point 6).
  - `accountd`'s `ns`, and `logind`'s and `privd`'s, keep `/etc`, which must exist when their views are derived.
  - `ramfsd` no longer needs to come before anyone but `logind`.
- **C4. `accountd`'s write (§10.2).** On every change, before answering:
  1. write `passwd.new`, `group.new`, `hashes.new` and `retired.new` (each truncated, one write);
  2. create the empty `new.ready`;
  3. `sync_all` `new.ready` (one commit holds all five);
  4. rename each `X.new` over `X`;
  5. remove `new.ready`;
  6. write `/etc/passwd` and `/etc/group`;
  7. answer.
  
  At start: if `new.ready` exists, take each `X.new` where present, else `X`, then finish the renames and remove the marker. Otherwise remove any stray `X.new` and read the four `X`.
  - *Why:* a timer commit can fall between any two requests. Without the marker, a cut could leave a new `passwd` beside an old `group`. A sync of every file would cost four commits; the marker costs one.
  - The copies get no sync, because `accountd` rewrites them at every start.
- **C5. Where the record comes from.**
  - When `/var/private/accountd/passwd` exists, it is loaded with the other three.
  - When the storage is empty (a RAM pool, or a pool made before Task 12), `accountd` loads `/boot`'s record and writes it to storage by C4.
  - Without storage in its view (configurations without `kurafsd`), it works as today.
  - `retired` gets a parser and a writer in `sumi_accounts::files` and is loaded with `Accounts::with_retired`.
  - The tools' line `(until the next start: accounts are kept in memory until Kura)` goes.
- **C6. xtask's seed.** `kura::make_image` gains `seed: &Seed { accounts: accounts::Files, console_conf: Vec<u8> }` and writes:
  - `service/accountd` with the four files (`retired` empty);
  - `/etc/passwd`, `/etc/group` and `/etc/console.conf`.
  
  The seed comes from the same image the boot uses (`accounts::source` for that ramdisk, the image's `console.conf`). xtask's code chooses the files, and nobody reads `.local` files by hand.
- **C7. Readers of `/boot/etc` that move:**
  - `ramfsd`'s `PASSWD`: gone in Task 10.
  - `accountd`'s load: storage (Task 12); `/boot` is the first boot's only.
  - brush `etc.rs`'s `PASSWD`, `GROUP` and `CONSOLE_CONF`: `/etc` first, `/boot/etc` as fallback, in brush patch 21 (`third_party/brush/SUMI.md`).
  - The timezone readers `logind` (main.rs:712), `privd` (program.rs:375) and `tools::system::local_zone`: through `sumi_config::console::read_conf`, `/etc/console.conf` then `/boot/etc/console.conf`.
  - Unchanged, with reasons:
    - `dispd` and `consoled` read the keyboard, hostname and scrollback before `kurafsd` is up ("Minors left").
    - `stdfs` tests `/boot` itself.
    - The `sumi-ns` and `sumi-config` test fixtures only name the path.
- **C8. Sessions see `/etc` and `/var`.** `session_view::KEEP` gains both, so `privd`'s and `logind`'s `ns` lines gain both. `/var/private` is then an empty directory in every session and `sudo` view (K9's visible proof).
- **What the boot tests check** (where each lives):
  - a home file survives two boots, with an unsynced change gone and a restart mid-session (Task 8, `kura` boot);
  - storage for a service survives two boots and is absent from others' views (Task 11, `kura` boot);
  - the write-flag refusal (Task 2, services boot, `selftest`);
  - the no-pool fallback (Task 10, the `normal-nopool` boot);
  - `useradd` and a home file across a reboot, the timezone persisting, `/var/private` empty to `sudo` (Task 14, the `login-persist` boot).

### Spec points settled here ([proposal]/[builder])

- §10.1's line spelling is `storage = own`. The limit `own 16M` is not built.
- §10.1's "mounted" place is Derive's `add` at `/var/private/NAME` (C1).
- §10.2's copies are root-owned `0644` and rewritten at each change and at each start.
- §10.2's "builder: list them" is C7.
- §5.3's cadence is the one in "Commit cadence" above.
- §21.7's number is 256 from Task 9's measurement.
- §21.8 is `keep_reserve = yes`.
- §23 entry 18 ("when the shipped system moves to a Kura disk"): in this stage (Task 10), with a RAM pool when the disk has none.
- §5.1's `/var/log` and `/var/state` are made empty at format (Task 3).

---

### Task 1: Create carries its mode; directory cursors are `u64`; `CROSS_DEVICE` (items 5, §5.4)

**Files:**
- Modify:
  - `crates/sumi-proto/src/{dir.rs,lib.rs}`, `crates/sumi-proto/src/tests/*` (the `Open`, `ReadDir`, `ReadDirReply` round trips)
  - `crates/sumi-ns/src/server.rs` (the forward keeps `mode`; `READ_DIR` cursor), `crates/sumi-ns/src/tests/handler.rs`
  - `crates/sumi-bootfs/src/{lib.rs,tests.rs}`
  - `crates/sumi-ramfs/src/{lib.rs,tests.rs}`, `user-std/ramfsd/src/main.rs`
  - `user/sumi-rt/src/ns.rs`, `user/testprogs/src/bin/ns_rules.rs`
  - `third_party/rust-std-sumi/files/std/src/sys/pal/sumi/{ns.rs,fs.rs}`, `third_party/rust-std-sumi/files/std/src/os/sumi/fs.rs`
  - `user-std/sumi-posix/src/{calls.rs,sys.rs}` and its tests

**Interfaces:**
- Produces:
  - `dir::Open { flags: u32, mode: u16, path: &str, on_behalf_of: Option<Stamp> }`;
  - `dir::ReadDir { cursor: u64 }`, `dir::ReadDirReply { next_cursor: u64, entries }`;
  - `sumi_proto::CROSS_DEVICE`, `sumi_proto::dir::CREATE_MODE_BITS`;
  - `sumi_ramfs::Fs::open(.., flags, mode: u16, who, now)` (the `mode` argument is new, after `flags`);
  - `sumi_ramfs::Fs::read_dir(.., cursor: u64, ..)`;
  - `std::os::sumi::fs::OpenOptionsExt::mode(&mut self, mode: u32) -> &mut Self`;
  - `sumi_rt::ns::open_mode(conn, path, flags, mode, deadline)`, with the old `open` sending `0o644`;
  - the `sumi-posix` trait `Os::open(road, path, flags, mode: u16)`.

- [ ] **Step 1: Write the failing tests.**
  - sumi-proto:
    - `open_carries_its_mode`: encode/decode `Open { flags: CREATE, mode: 0o600, .. }` gives `mode == 0o600`. A mode above `0o7777` is `BAD_MESSAGE` on decode.
    - `read_dir_cursor_is_u64`: `ReadDir { cursor: 1 << 40 }` and `ReadDirReply { next_cursor: u64::MAX, .. }` round-trip.
    - `cross_device_is_its_own_status`: `CROSS_DEVICE == -112`, distinct from every other status constant.
  - sumi-ns: `forward_keeps_the_mode`: an `Open { CREATE, mode: 0o600 }` through a mount is forwarded with `mode == 0o600` and `on_behalf_of` set.
  - sumi-ramfs:
    - `create_carries_its_mode`: `open(.., CREATE|WRITE, 0o600, test)` makes a node whose `stat().mode == 0o600`. `guest` is refused its open at once (no window). `0o7777` is kept as `0o777`.
    - `read_dir` tests take `u64` cursors.
  - sumi-posix: `open_sends_the_mode_in_the_create`: on the fake `Os`, `open("/tmp/x", O_CREAT|O_EXCL|O_WRONLY, 0o640)` with umask `0o022` records exactly one `Open` with mode `0o640` and no `SetMode`. With umask `0o077` the mode is `0o600`.
- [ ] **Step 2: Run** `cargo test -p sumi-proto -p sumi-ns -p sumi-ramfs -p sumi-bootfs --offline` and the `sumi-posix` host tests. Expected: FAIL (does not compile); quote it.
- [ ] **Step 3: Implement.**
  - `Open` encodes `mode` after `flags`.
  - Servers use `mode & CREATE_MODE_BITS` only with `CREATE`.
  - `ramfsd` passes it through.
  - `std`'s `OpenOptions` gains a `mode: u32` field (default `0o644`) and `OpenOptionsExt`.
  - `fs.rs` maps `CROSS_DEVICE` to `CrossesDevices`, keeping the `UNSUPPORTED` mapping for `nsd`'s directories.
  - `sumi-posix` maps `CROSS_DEVICE` to `EXDEV`, sends the mode in the open and deletes `created()`'s `SetMode` path.
  - `ReadDir`'s users store `u64`.
- [ ] **Step 4: Run** the same host tests, clippy for the root packages, then one full `cargo xtask test` (`pgrep -x xtask` first). Expected: PASS. Every boot is unchanged, since files are still `0o644` by default.
- [ ] **Step 5: Commit** `feat(proto): create carries its mode; u64 directory cursors; CROSS_DEVICE`.

### Task 2: `virtio-blk` refuses writes without `WRITE` (item 3)

**Files:**
- Modify: `crates/sumi-blk/src/lib.rs` (+ tests), `user/virtio-blk/src/main.rs`, `user/testprogs/src/bin/{selftest.rs,kuratest.rs}`, `xtask/src/main.rs` (the services boot's expected lines)

**Interfaces:**
- Produces:
  - `sumi_blk::Blk::open(from, conn, path, flags)` stores `writable = flags & dir::WRITE != 0` per client.
  - `block::WRITE` from a client that is not writable answers `from_error(Error::AccessDenied)`.
  - `virtio-blk`'s `Handler::open_flags()` returns `dir::NODE | dir::DIRECTORY | dir::WRITE`.

- [ ] **Step 1: Write the failing tests.**
  - sumi-blk:
    - `writes_need_a_write_open`: a client opened without `WRITE` gets `ACCESS_DENIED` for `WRITE`, while `READ`, `GET_INFO`, `ATTACH_VMO` and `FLUSH` still answer `OK`. A client opened with `WRITE` writes.
    - `eight_readers_and_one_writer`: 8 clients, one of them writable; only it writes.
  - `selftest` (services boot) gains the case `disk_write_needs_write_flag`: an open without `WRITE`, then a write to sector 100, is refused with `AccessDenied`. Expected line `selftest  disk_write_needs_write_flag ok`.
- [ ] **Step 2: Run** `cargo test -p sumi-blk --offline`, then `cargo xtask test --boots`. Expected: FAIL.
- [ ] **Step 3: Implement.** `selftest`'s writing case and `kuratest` open with `WRITE`.
- [ ] **Step 4: Run** the host tests and one full `cargo xtask test`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(blk): writes need a connection opened for writing`.

### Task 3: Kura disks everywhere; the kept run disk

**Files:**
- Modify:
  - `xtask/src/{main.rs,qemu.rs,kura.rs}`
  - `user/devdemo/src/main.rs`, `user/testprogs/src/bin/selftest.rs`
  - `.gitignore`

**Interfaces:**
- Consumes: stage 2's `kura::make_image(path, bytes, fresh, now_ns)`, `kura::open_pool`, `KURA_DISK_BYTES`.
- Produces:
  - `kura::make_image` also makes `var/log`, `var/state` and `var/private` (`0/0/0o755`);
  - `fn run_disk(root: &Path) -> Result<PathBuf, String>` (main checkout, lock, make or rename-and-make);
  - `boot_files` gives every boot a fresh Kura disk, and `kura_boot_files` folds into it;
  - `write_disk`, `DISK_BYTES` and `DISK_IMAGE`'s `SUMI` contents are removed.

- [ ] **Step 1: Write the failing tests** (xtask host):
  - `main_checkout_from_a_worktree`: given `git rev-parse --git-common-dir` output `/x/os/.git`, the run disk is `/x/os/run/disk.img`. Given `.git` (the main checkout), it is `<root>/run/disk.img`.
  - `a_foreign_run_disk_is_kept_as_old`: a 4 MiB file of `SUMI` sectors at the run path is renamed `disk.img.old`. A new 256 MiB Kura disk opens (`kura::open_pool`), and the returned message names `run/disk.img.old`.
  - `a_kura_run_disk_is_kept`: a second call leaves the disk byte-identical.
  - `new_pools_have_var_dirs`: `make_image` gives `log`, `state` and `private` in `var`, each `0/0/0o755`.
  - Boot strings: the normal boot expects `blk0: 131072 sectors, sector 1 "EFI PART"`, and the services boot expects `blk0: 131072 sectors of 512 bytes`.
- [ ] **Step 2: Run** `cargo test -p xtask --offline`. Expected: FAIL.
- [ ] **Step 3: Implement.**
  - `devdemo` reads sector 1 and logs its first 8 bytes.
  - `selftest`'s `disk_read` checks `EFI PART` at sector 1, and `disk_info` checks 131 072 sectors.
  - `cargo xtask run` uses `run_disk`, holding the lock until QEMU exits.
- [ ] **Step 4: Run** the host tests, then one full `cargo xtask test`. Expected: PASS. Also run `cargo xtask run` once, until the login prompt, and quit: `run/disk.img` exists in the main checkout and `git status` there is clean.
- [ ] **Step 5: Commit** `feat(xtask): every boot gets a Kura disk; cargo xtask run keeps run/disk.img`.

### Task 4: A reserve kept across restarts (item 8)

**Files:**
- Modify: `crates/sumi-config/src/{lib.rs,tests.rs}`, `user/sumi-rt/src/supervise.rs`, `user/testconf/services.conf` (`crashy` gains `keep_reserve = yes` and a reserve), `xtask/src/main.rs` (the services boot's line)

**Interfaces:**
- Produces:
  - `Node.keep_reserve: bool` (key `keep_reserve`, values `yes`/`no`, services only);
  - `Limits::held_and_instance(&self, in_force: &JobLimits, default_share: Option<u8>) -> (JobLimits, JobLimits)`: the held job's limits (caps and reserves) and the instance's (same caps, reserves 0);
  - `Children` keeps `held: BTreeMap<String, Handle>`.
  - `start_steps` creates the held job on the first start (`JOB_NEW_APP` when `ctx.new_apps`) and the instance below it with flags 0.
  - Logged once per held job: `{name}: reserve held across restarts`.

- [ ] **Step 1: Write the failing tests.**
  - sumi-config:
    - `keep_reserve_parses_and_needs_a_reserve`: `keep_reserve = yes` without a reserve is refused with `keep_reserve needs reserve_frames or reserve_kernel_bytes`, and so is `keep_reserve` on a supervisor. `keep_reserve = maybe` is refused.
    - `held_and_instance_split_the_reserve`: for `frames:8192 reserve_frames:1024`, the held job is `frames 8192, reserve_frames 1024` and the instance `frames 8192, reserve_frames 0`.
  - The services boot expects `crashy: reserve held across restarts` exactly once (a `Forbid` on a second), then crashy's existing restart lines.
- [ ] **Step 2: Run** `cargo test -p sumi-config --offline`. Expected: FAIL.
- [ ] **Step 3: Implement.** On a node's removal (none today) the held job would be closed. Write a doc line saying so.
- [ ] **Step 4: Run** the host tests and one full `cargo xtask test`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(supervise): keep_reserve holds a service's reserve across restarts`.

### Task 5: A refused create no longer wedges a volume (item 30)

**Files:**
- Modify: `crates/sumi-kurafs/src/{dir.rs,check.rs,lib.rs}`, `crates/sumi-kurafs/src/tests/volume.rs`

**Interfaces:**
- Produces: `Event::NextObjMoved { vol: u64, from: u64, to: u64 }`, and `check::Report.next_obj_behind: u64`.

- [ ] **Step 1: Write the failing tests:**
  - `a_refused_create_moves_next_obj`: put an item at `next_obj` by hand (as A5's occupied-id test does). `create` is `Err(Damaged(..))`, `take_events()` holds one `NextObjMoved` whose `to` is the highest object + 1, and the next `create` succeeds. After a commit, `check()` is clean.
  - `check_reports_next_obj_behind`: an image whose volume counter is ≤ its highest object gives `next_obj_behind == 1`.
- [ ] **Step 2: Run** `cargo test -p sumi-kurafs --offline`. Expected: FAIL.
- [ ] **Step 3: Implement** (one lookup at the end of `(obj, .., ..)` space).
- [ ] **Step 4: Run** the tests and clippy. Expected: PASS, under 60 s.
- [ ] **Step 5: Commit** `fix(kurafs): a refused create moves next_obj past the highest object`.

### Task 6: `sumi-kurafs-serve`: the tree and F1 on Kura

**Files:**
- Create: `crates/sumi-kurafs-serve/{Cargo.toml,src/lib.rs,src/tree.rs,src/status.rs,src/tests/mod.rs,src/tests/f1.rs,src/tests/tree.rs}`
- Modify: `Cargo.toml` (members), `crates/sumi-ramfs/src/lib.rs` (`check_mode`)

**Interfaces:**
- Consumes: `sumi_kurafs::{Pool, Disk, VolId, ObjId, ObjKind, Owner, VolumeKind, Error, sim::SimDisk}`, and `sumi_ramfs::{check_mode, Who, NOBODY, CREATE_MODE}`.
- Produces:
  - `pub enum Node { Homes, In { vol: VolId, obj: ObjId } }`;
  - `pub struct Opened { pub node: Node, pub kind: u32, pub read: bool, pub write: bool }`;
  - `pub struct Fs<D: Disk>`, `Fs::new(pool: Pool<D>, pool_uuid: [u8; 16]) -> Self`, `Fs::pool(&self) -> &Pool<D>`;
  - `Fs::volume_root(&self, name: &str) -> Result<Node, Status>`.
  - Methods with `sumi_ramfs::Fs`'s names and argument order, `Node` in place of the inode number and `u64` cursors:
    - `open(from, path, flags, mode, who, now)`
    - `mkdir(from, path, mode, who, now)`
    - `unlink(dir, name, who, now)`
    - `rename(dir, from, to, who, now)`
    - `set_mode(node, mode, who, now)`
    - `set_mtime(node, who, when: Option<u64>, opened_for_write, now)`
    - `stat(node) -> Result<Stat, Status>`
    - `read(node, off, len)`, `write(node, off, data, now)`, `set_size(node, size, now)`
    - `read_dir(node, who, cursor: u64, max_bytes) -> Result<(Vec<Entry>, u64), Status>`
    - `snapshot_allowed(node, who)`
  - `pub struct Stat { size, kind, uid, gid, mode, mtime_ns, file_id: u64, service_id: u64 }`.
  - `pub fn status(e: sumi_kurafs::Error) -> Status`:
    - `NotFound` → `NOT_FOUND`; `Exists` → `EXISTS`; `NotDir` → `NOT_DIR`; `NotEmpty` → `NOT_EMPTY`;
    - `InvalidName` → `BAD_PATH`; `NoSpace`, `TooBig` → `NO_SPACE`; `ReadOnly` → `ACCESS_DENIED`;
    - `IsDir` and `Invalid` → the status `sumi-ramfs` answers for the same call;
    - `Damaged`, `Disk`, `Failed` → `IO`.

  Tests build a pool on `SimDisk::new(64 << 20)` with stage 2's system volumes plus `home/test` (1000), `home/guest` (1001) and a scratch volume `tmp-test` with a `1777` root for the sticky cases.

- [ ] **Step 1: Write the failing tests.**
  - In `f1.rs`, carry these `sumi-ramfs` tests scenario by scenario, same names and expectations, on Kura:
    - `check_follows_the_unix_rules`, `owner_rw_others_denied_0700`, `group_read_0750`, `sticky_tmp_only_owner_removes`;
    - `open_flags`, `mkdir_set_mode_and_search`, `rename_over_existing_file`, `opens_act_as_the_held_identity`;
    - `set_mtime_rules`, `snapshot_needs_the_execute_bit`, `snapshot_has_no_root_exception`;
    - `create_carries_its_mode`.
  - In `tree.rs`:
    - `home_lists_the_home_volumes`: `/home` lists `guest` and `test` in order, with cookie paging at `max_bytes` small enough for one entry. Its stat is `0/0/0o755`.
    - `nothing_is_made_in_home_itself`: `mkdir`, create and `unlink` in `/home` are `ACCESS_DENIED` for 0, 1000 and `nobody`.
    - `rename_within_a_volume_is_atomic`: after the rename, exactly one name exists (also after `commit` and reopen).
    - `rename_across_volumes_is_cross_device`: `/home` `test/x` → `guest/x` is `CROSS_DEVICE` with both trees unchanged; `/etc` → `/var` likewise.
    - `stat_ids_are_stable`: `file_id` and `service_id` are equal after commit, reopen and a second `Fs::new`. Two volumes' roots differ in `service_id`.
    - `cookies_survive_changes`: a `read_dir` continued after an unlink in between neither repeats nor skips a remaining name.
    - `disk_damage_is_a_status`: an image with a damaged leaf answers `IO` to `read`, and never panics.
- [ ] **Step 2: Run** `cargo test -p sumi-kurafs-serve --offline`. Expected: FAIL (does not compile).
- [ ] **Step 3: Implement.** `check_mode` in `sumi-ramfs`, with `check` calling it (`cargo test -p sumi-ramfs` stays green). Then the tree.
- [ ] **Step 4: Run** both crates' tests and clippy (indexing lint on). Expected: PASS.
- [ ] **Step 5: Commit** `feat(kurafs-serve): the files tree over a Kura pool, F1 word for word`.

### Task 7: `sumi-kurafs-serve`: homes, storage volumes, commit policy

**Files:**
- Create: `crates/sumi-kurafs-serve/src/{homes.rs,policy.rs}`, `src/tests/{homes.rs,policy.rs}`
- Modify: `crates/sumi-kurafs-serve/src/lib.rs`

**Interfaces:**
- Consumes: Task 6.
- Produces:
  - `pub struct SkelEntry { pub path: String, pub dir: bool, pub data: Vec<u8> }`;
  - `Fs::make_home(name, uid, gid, skel: &[SkelEntry], again: bool, now) -> Result<(), Status>`;
  - `Fs::remove_home(name, uid, recursive: bool, skel, now) -> Result<(), Status>`;
  - `Fs::owns_any(uid) -> Result<bool, Status>` (File volumes only);
  - `Fs::homes_from(passwd: &str, skel, now) -> Result<(usize, usize), Status>` (total, made: root and uid ≥ 1000, `again = true`);
  - `Fs::open_storage(name: &str, now) -> Result<Node, Status>` (`service/NAME`, made `0/0/0o700` if missing; a bad name is `BAD_MESSAGE`).
  - Policy:
    - `Fs::changed_calls(&self) -> u32`
    - `Fs::commit_due(&self, now) -> bool`
    - `Fs::next_commit_at(&self) -> Option<u64>`
    - `Fs::commit(&mut self, now) -> Result<u64, Status>`
    - `Fs::sync(&mut self, now) -> Result<(), Status>` (commits only if changed)
    - `Fs::with_room<T>(&mut self, now, f: impl FnMut(&mut Self) -> Result<T, Status>) -> Result<T, Status>` (item 55 and 58: on `NO_SPACE`, commit once and call `f` once more)

- [ ] **Step 1: Write the failing tests.**
  - `homes.rs`, carried from `sumi-ramfs`:
    - `make_home_charges_the_new_uid` becomes `make_home_makes_a_volume`: `home/bob` exists with root `1003/1003/0o700` and the skeleton's files byte-equal.
    - `make_home_refuses_a_uid_that_owns_nodes` (a file of 1003's in `/etc`), and that it is allowed with `again`.
    - The `remove_home_*` cases: `NOT_FOUND`, `ACCESS_DENIED`, `NOT_EMPTY` unless skeleton-only, and `recursive` removing the volume.
    - New: `a_home_made_again_holds_only_the_skeleton` (Review Focus 5): bob writes `~/secret`; `remove_home(recursive)`; `make_home("bob", 1004, ..)`. The volume holds only the skeleton, `lookup` of `secret` is `NOT_FOUND`, and the same holds after commit and reopen.
    - `homes_from_makes_the_missing`: a passwd with root, a system uid 5 and 1000/1001, where `home/test` already exists, gives `(3, 2)`. Nothing is made for uid 5.
    - `storage_is_made_once`: `open_storage("accountd")` twice gives the same volume, `0/0/0o700`, `VolumeKind::Service`. `open_storage("../x")` is `BAD_MESSAGE`.
  - `policy.rs`:
    - `commit_after_five_seconds`: a change at t, then `commit_due(t + 4.9 s)` is false and `commit_due(t + 5 s)` true. `next_commit_at() == Some(t + 5 s)`, and `None` after the commit.
    - `commit_after_a_batch`: after `BATCH_OPS` changing calls, `commit_due` is true at once.
    - `sync_commits_only_changes`: sync with nothing changed leaves `last_commit()` the same; after a write, sync advances it by one.
    - `a_full_pool_answers_no_space_and_recovers` (Review Focus 4): on a 32 MiB `SimDisk`, write 1 MiB files until `NO_SPACE`. `is_failed()` is false. Unlink two, `commit`, and a 1 MiB write succeeds.
    - `no_space_commits_once_then_retries`: the reservation exhausted (calls without commit past `RESERVE_PER_OP`'s room) is answered `OK` through one commit inside `with_room`, so `last_commit` advances by exactly one.
    - `a_retry_may_be_refused_while_others_hold_the_room` (item 58): with an open reservation held by a second pending change of another uid, the retry answers `NO_SPACE` and nothing changes.
- [ ] **Step 2: Run** `cargo test -p sumi-kurafs-serve --offline`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the tests and clippy. Expected: PASS.
- [ ] **Step 5: Commit** `feat(kurafs-serve): homes and storage as volumes; commit policy`.

### Task 8: `kurafsd` serves the `kura` boot

**Files:**
- Create: `user-std/kurafsd/{Cargo.toml,src/main.rs,src/blk.rs,src/mem.rs,src/conn.rs}`, `user-std/kurafstest/{Cargo.toml,src/main.rs}`
- Modify:
  - `user-std/Cargo.toml` (members)
  - `user/testconf/kura.conf`
  - `xtask/src/{image.rs,main.rs}` (programs; the `kura` boot's script and host check)
- Delete: `user/testprogs/src/bin/kuratest.rs` and its image entry

**Interfaces:**
- Consumes: Tasks 1–7, and stage 2's `kuratest` `BlkDisk` (moved into `blk.rs`).
- Produces:
  - `kurafsd` serving the nodes `home`, `etc`, `var` and `admin` (homes protocol, moved from `ramfsd`'s `homes_request`).
  - `blk::BlkDisk` with item 47 (`BLK_REQUEST_NS`, `Gone`, fresh VMO after a timeout).
  - `mem::MemDisk::new(bytes) -> Result<MemDisk, Status>` over a mapped memory object.
  - Arguments `exit_after_commit N` (test only).
  - `kura.conf`: `devd`, then `[service kurafsd]` with the shipped lines plus `args = exit_after_commit 2`, then `[service kurafstest] parent = init restart = never ns = /boot /home /etc`.
  
  `kurafstest` runs as uid 0 and works in `/home/root` (the Kura image's accounts are root alone). Its lines (tag `kurafstest`):
  - boot 1: `wrote and synced`, `uncommitted change made`;
  - boot 2: `read back passed`, `restart_seen`, `opens held 256` (Task 9), `FAILED: {what}`.

- [ ] **Step 1: Write the failing tests.**
  - `kurafsd` host tests:
    - `blk_timeout_is_gone`: a fake block connection that never answers gives `DiskError::Gone` after `BLK_REQUEST_NS` and a fresh VMO for the next request.
    - `blk_closed_is_gone`.
  - The `kura` boot (xtask), two boots on one disk.
    - **Boot 1:**
      - `kurafsd  pool on blk0 at commit`, `1 homes (1 made)`.
      - `kurafstest` writes `/home/root/data` (stage 2's `DATA_LEN` and `pattern`) and `note` (`NOTE_1`), and `sync_all`s: `wrote and synced`.
      - It writes `uncommitted` (4096 × `0xAB`) with no sync, and `uncommitted change made`.
      - QEMU is killed at that line.
    - **Boot 2:**
      - `kurafsd  pool on blk0 at commit`, `1 homes (0 made)`.
      - `kurafstest` checks `data` byte for byte and `note`, and checks that `uncommitted` is `NotFound`: `read back passed`.
      - It holds `note` open, appends `NOTE_2`, and syncs; `kurafsd`'s second commit gives `stopping after commit` and its exit.
      - The held file's next read answers an error within 2 s (not a hang). `kurafstest` reopens (retrying up to 5 s) and finds `NOTE_2` there: `restart_seen`.
      - `supervisor`/`init` logged `kurafsd: reserve held across restarts` once (Review Focus 3).
    - **On the Mac:** `kura::check_image` is clean, and the host reads volume `home/root`'s `note` as `NOTE_1 + NOTE_2`.
- [ ] **Step 2: Run** the `kurafsd` host tests and `cargo xtask test --boots`. Expected: FAIL.
- [ ] **Step 3: Implement.**
  - **Start:** wait for `/dev/blk0` (`BLK_WAIT_NS`), open it with `WRITE`, `gpt::find` the Kura partition, then `Pool::open(.., ReadWrite)`. On no disk, no partition or `Error::NotKura`-class errors, use `MemDisk` + `Pool::format` + the system volumes.
  - Then `homes_from`, `Server::new`, and the loop: port, timer at `next_commit_at`, `DRAIN`, then the commit if due.
  - `SYNC` replies wait for the drain's commit.
  - Every `Pool` error that fails the pool: log, exit 5.
  - `GET_SNAPSHOT` as `ramfsd`'s `make_snapshot` (no quota charge: Kura has no per-user quota yet; "Minors left").
- [ ] **Step 4: Run** the host tests and one full `cargo xtask test`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(kurafsd): serve homes, /etc and /var from a Kura pool; the kura boot`.

### Task 9: The open allowance, measured (item 7)

**Files:**
- Modify: `crates/sumi-ns/src/admission.rs` (+ tests), `user/sumi-rt/src/serve.rs`, `user-std/kurafsd/src/{main.rs,conn.rs}` (+ host test), `user-std/kurafstest/src/main.rs`, `xtask/src/main.rs`

**Interfaces:**
- Produces:
  - `Admission::with_cap(per_app: usize) -> Admission`, with `Admission::new()` = `with_cap(CONNECTIONS_PER_APP)`;
  - `Server::with_allowance(port, outgoing, per_app: usize) -> Result<Server, Status>`, with `Server::new` unchanged;
  - `kurafsd` uses `OPENS_PER_APP`.

- [ ] **Step 1: Write the failing tests.**
  - sumi-ns:
    - `a_cap_of_256`: 256 opens of one app are admitted, the 257th is refused with today's status, and another app is still admitted.
    - `new_keeps_64`.
  - `kurafsd`:
    - `connection_cost_is_measured`: a counting global allocator in the test binary. Open 256 `Conn`s through the handler's own `open` path on a `SimDisk` pool, measure the growth / 256, print it, and assert `≤ CONN_COST_MAX`.
    - The `const` bound assertion from "Item 7" above.
  - The `kura` boot's second boot: `kurafstest` opens `/home/root/note` 256 times and holds them all: `opens held 256`. The 257th is refused: `kurafstest  257th refused`. Closing all of them then leaves `kurafsd` serving (one more open works).
- [ ] **Step 2: Run** `cargo test -p sumi-ns --offline`, the `kurafsd` host tests, and `cargo xtask test --boots`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** them, then one full `cargo xtask test`. Expected: PASS. Quote the measured bytes per connection in the report and in Task 15's F-entry.
- [ ] **Step 5: Commit** `feat(kurafsd): 256 opens per app, measured`.

### Task 10: `kurafsd` takes `/home`; `ramfsd` keeps `/tmp`; the no-pool boot

**Files:**
- Modify:
  - `user/conf/services.conf`, `user/testconf/login.conf` (`kurafsd` placed per C3; `ramfsd`'s `publish = tmp:/tmp`)
  - `crates/sumi-config/src/{lib.rs,tests.rs}` (`CODE_AUTHORITY_HOLDERS`; the configured-services tests)
  - `user-std/ramfsd/src/main.rs` (homes, `PASSWD`, skeleton and admin node removed)
  - `crates/sumi-ramfs/src/{lib.rs,tests.rs}` (`make_home`, `remove_home`, `is_skeleton_only`, `remove_tree`, `owns_any` and their tests removed; carried in Task 7)
  - `xtask/src/main.rs` (expected lines; the new `normal-nopool` boot)

**Interfaces:**
- Consumes: Tasks 8 and 9.
- Produces:
  - `sumi_config::CODE_AUTHORITY_HOLDERS`, and the error `grant code_authority is only for ramfsd and kurafsd`.
  - `ramfsd`'s line becomes `0 homes; …` → `/tmp: {N} MiB and at most {M} files per user` (the quarter numbers unchanged).
  - The boot `normal-nopool`: the normal image with a 64 MiB disk of zeros (no GPT).

- [ ] **Step 1: Write the failing tests.**
  - sumi-config:
    - `code_authority_only_for_its_holders`: `code_authority` on a node named `other` is refused.
    - `kurafsd_is_configured` (shipped and login): `kurafsd` before `accountd`, `restart = always`, `keep_reserve`, its publish list, and `ramfsd`'s publish exactly `tmp:/tmp`.
  - xtask:
    - The normal boot expects `kurafsd  pool on blk0 at commit`, `kurafsd  1 homes (1 made)` and `ramfsd  /tmp: 64 MiB and at most 43662 files per user`.
    - The login boot expects `kurafsd  4 homes (4 made)` and `ramfsd  /tmp: 61 MiB and at most 41615 files per user`.
    - `normal-nopool` expects `kurafsd  no pool on blk0 (`, `kurafsd  1 homes (1 made)`, and the normal boot's login prompt line.
    - The fude boots' `x3` (a program run from `~`) and the login boot's `stdfs` home cases pass unchanged.
- [ ] **Step 2: Run** `cargo test -p sumi-config -p sumi-ramfs --offline`, then `cargo xtask test --boots`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the host tests and one full `cargo xtask test`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(kurafsd): homes move to Kura; ramfsd keeps /tmp; a pool in RAM without a disk`.

### Task 11: Service storage (§10.1)

**Files:**
- Modify:
  - `crates/sumi-proto/src/{lib.rs,storage.rs (new)}`
  - `crates/sumi-config/src/{lib.rs,tests.rs}`
  - `user/sumi-rt/src/{serve.rs,supervise.rs}`, `user/init/src/main.rs` (`Ctx.storage`)
  - `user-std/kurafsd/src/main.rs` (the `storage` node)
  - `user/testconf/kura.conf` (`kurafstest` gains `storage = own`), `user-std/kurafstest/src/main.rs`
  - `user/conf/services.conf`, `user/testconf/login.conf` (`accountd` gains `storage = own`)
  - `docs/hierarchy.md` (`/var/private/NAME`'s row: "Derive's `add`, Task 11")
  - `xtask/src/main.rs`

**Interfaces:**
- Produces:
  - `sumi_proto::storage::{OPEN_STORAGE, OpenStorage}`;
  - `Node.storage: Option<Storage>`, with `pub enum Storage { Own }`, and `sumi_config::{STORAGE_NODE, STORAGE_VIEW_PREFIX}`;
  - `Server::adopt_node(&mut self, end: Handle, key: u64) -> Result<(), Status>`;
  - `Ctx.storage: Option<Handle>`;
  - `start_steps` steps 1–4 of C1, and the start handle name `storage`.

- [ ] **Step 1: Write the failing tests.**
  - sumi-proto: `open_storage_round_trips` (and a name with `/` is `BAD_MESSAGE`).
  - sumi-config, one test per rule of C2: `storage_only_for_inits_children`, `storage_needs_a_storage_publisher`, `storage_takes_only_own`, `nobody_keeps_the_storage_node` (`ns = /admin` refused, and so are `/` and `/admin/kurafs-storage`), `storage_and_var_do_not_mix`.
  - The `kura` boot:
    - Boot 1: `kurafsd  storage for kurafstest opened`. `kurafstest` writes `/var/private/kurafstest/x` (`kept`) and syncs: `storage written`. It checks that its view has no `/var/log` (only the added path): `storage alone`.
    - Boot 2: `storage read back` (`x == "kept"`). The start handle `storage` reads the same directory: `storage handle agrees`.
- [ ] **Step 2: Run** the host tests and `cargo xtask test --boots`. Expected: FAIL.
- [ ] **Step 3: Implement.**
  - `kurafsd`'s `storage` node accepts only `OpenStorage` (anything else is `UNSUPPORTED`).
  - In `kura.conf` and the shipped and login configurations, `kurafsd`'s `publish` gains `storage:/admin/kurafs-storage`.
  - In the shipped and login configurations `accountd` gains `storage = own` and `ns = /boot /etc`; it does not use them until Task 12.
- [ ] **Step 4: Run** them, then one full `cargo xtask test`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(storage): a service's own volume, added to its view at /var/private/NAME`.

### Task 12: `accountd` keeps its record on disk; public copies; xtask's seed

**Files:**
- Modify:
  - `crates/sumi-accounts/src/{lib.rs,files.rs}` (+ tests)
  - `user-std/accountd/src/main.rs` (+ a `store.rs` module)
  - `user-std/tools/src/{system.rs,specs.rs}` (the "until Kura" line)
  - `xtask/src/{kura.rs,accounts.rs,main.rs}`

**Interfaces:**
- Produces:
  - `files::parse_retired(text: &str) -> Result<BTreeSet<u32>, ParseError>` and `files::write_retired(set: &BTreeSet<u32>) -> String`;
  - `Record.retired: String`, `Accounts::with_retired(self, retired: BTreeSet<u32>) -> Accounts`;
  - in `accountd`'s `store.rs`: `load(dir: &Path) -> io::Result<Option<Texts>>` and `save(dir: &Path, record: &Record) -> io::Result<()>` (C4's sequence), `write_copies(record)`;
  - `kura::Seed { accounts: accounts::Files, console_conf: Vec<u8> }` and `make_image(.., seed: &Seed)`.

- [ ] **Step 1: Write the failing tests.**
  - sumi-accounts:
    - `retired_round_trips`: one number per line, ascending; a bad line is a `ParseError` naming it.
    - `retired_survives_a_load`: a user removed (uid 1003 retired), then `record()` → `load` + `with_retired`, then `add_user` gives 1004, not 1003.
  - `accountd` host tests (on a temporary directory):
    - `save_then_load_gives_the_record`.
    - `a_cut_before_the_marker_keeps_the_old`: only the `.new` files are present, so the old record loads and the strays are removed.
    - `a_cut_after_the_marker_keeps_the_new`: the marker and two renames done, so the new record loads and the renames are finished.
  - xtask:
    - `seeded_pool_holds_the_record`: `make_image` with a seed gives `service/accountd`'s four files byte-equal to `accounts::files(..)`, `retired` empty, all `0o600`; `/etc/passwd` and `/etc/group` `0o644`; `/etc/console.conf` equal to the image's.
  - Boots:
    - The normal boot expects `accountd  1 users, 2 groups (from storage)`, and the login boot `4 users, 5 groups (from storage)`.
    - `normal-nopool` expects `accountd  1 users, 2 groups (from /boot, written to storage)`.
    - The login boot's `u1.out` no longer expects the "until Kura" line.
- [ ] **Step 2: Run** `cargo test -p sumi-accounts -p xtask --offline`, the `accountd` host tests, and `cargo xtask test --boots`. Expected: FAIL.
- [ ] **Step 3: Implement.**
  - `accountd`'s `changed()` now calls `store::save` and `write_copies`, then answers. A save error answers `IO`, logs it, and keeps the in-memory change out (the change is rolled back by reloading the last saved record).
  - At start it writes the copies.
  - `cargo xtask run`'s kept disk is seeded when made (Task 3's `run_disk` passes the seed).
- [ ] **Step 4: Run** them, then one full `cargo xtask test`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(accountd): the record lives in accountd's storage; /etc copies; xtask seeds the pool`.

### Task 13: Readers of `/boot/etc` move; sessions see `/etc` and `/var`

**Files:**
- Modify:
  - `crates/sumi-config/src/{console.rs,session_view.rs,tests.rs}`
  - `user-std/logind/src/{main.rs,session.rs,dialogue.rs}`, `user-std/privd/src/program.rs`, `user-std/tools/src/system.rs`
  - `third_party/brush/brush-core/src/sys/sumi/{etc.rs,users.rs}` as patch 21 (`third_party/brush/patches/` and `third_party/brush/SUMI.md`)
  - `user/conf/services.conf`, `user/testconf/login.conf` (`logind`'s and `privd`'s `ns` gain `/etc /var`)
  - `xtask/src/main.rs`

**Interfaces:**
- Produces:
  - `sumi_config::console::ETC_PATH: &str = "/etc/console.conf"`;
  - `console::read_conf(read: impl Fn(&str) -> Result<Vec<u8>, String>) -> Result<Vec<u8>, String>`: `ETC_PATH`, then on any error `PATH`;
  - `session_view::KEEP` gains `/etc` and `/var`.

- [ ] **Step 1: Write the failing tests.**
  - sumi-config:
    - `read_conf_prefers_etc`: with both paths readable, `/etc`'s bytes are returned. With `/etc` failing, `/boot`'s are.
    - `session_keeps_etc_and_var`, and the existing `privd_view_covers_the_session_keep_list` updated (the shipped and login configurations).
  - brush (its host tests, as patch 20's): `users_reads_etc_first`.
  - The login boot: `cat /etc/passwd > /tmp/e1.out` shows `e1.out: test:x:1000:`. `ls /var > /tmp/e2.out` lists `log`, `private` and `state`.
- [ ] **Step 2: Run** `cargo test -p sumi-config --offline`, brush's tests, and `cargo xtask test --boots`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** them, then one full `cargo xtask test`. Expected: PASS.
- [ ] **Step 5: Commit** `feat: settings and accounts read from /etc; sessions see /etc and /var`.

### Task 14: The `login-persist` boot: accounts, a home and the timezone across a reboot

**Files:**
- Modify: `xtask/src/main.rs` (a two-boot login script on one disk, by `kura_boot_check`'s mechanism)

**Interfaces:**
- Consumes: Tasks 10–13, and the login boot's existing steps (`FUDE_LOGIN`, the `sudo` password prompts, `useradd`).

- [ ] **Step 1: Write the boot** (RED: run before nothing else changes, so it fails only if a task above is incomplete; the RED is shown by running it with `accountd`'s `store::save` call commented out, which fails boot 2 at `id carol`).
  - **Boot 1:** as `shelltest`:
    - `useradd carol` (box, password), then `u-p1.out: ` the tool's success line;
    - `echo kept > ~/keep`;
    - `sed`-free timezone change: `printf 'timezone = EST5EDT,M3.2.0,M11.1.0\n' > /tmp/cc; sudo cp /tmp/cc /etc/console.conf` (box);
    - `sudo ls /var/private > /tmp/p3.out; echo $? >> /tmp/p3.out`, which expects `p3.out: 0` and nothing else listed (K9);
    - `sync` is not needed. `exit`, then wait 6 s (one commit interval) and kill QEMU.
  - **Boot 2:**
    - `accountd  5 users, 6 groups (from storage)`, `kurafsd  5 homes (0 made)`;
    - log in as `shelltest`: `id carol > /tmp/p4.out` expects `p4.out: uid=1003(carol)` (the smallest free uid: the login image holds 1000–1002);
    - `cat ~/keep` gives `p5.out: kept`;
    - `echo $TZ` gives `p6.out: EST5EDT,M3.2.0,M11.1.0`;
    - `ls /home` lists `carol`.
  - **On the Mac:** `kura::check_image` is clean.
- [ ] **Step 2: Run** `cargo xtask test --boots` with the RED edit. Expected: FAIL at `p4.out`. Then revert the edit.
- [ ] **Step 3: Run** one full `cargo xtask test`. Expected: PASS.
- [ ] **Step 4: Commit** `test(kurafsd): accounts, a home and the timezone survive a reboot`.

### Task 15: Docs: invariants, hierarchy, spec §23, rulings

**Files:**
- Modify: `docs/invariants.md`, `docs/hierarchy.md`, the spec's §23, this plan's "Rulings made during the build" and "Minors left", `docs/superpowers/plans/*-followups.md` for phase 10 (a new one if none exists)

- [ ] **Step 1: Write**
  - **Invariants:**
    - **K5:** amend for this stage's commit cadence and `SYNC`.
    - **K6:** F1 on Kura through `check_mode`, with `Where`/`Checked by` naming Task 6's tests.
    - **K7:** items 55 and 58.
    - **K8:** item 30's event, item 47's `Gone`, the serve crate's indexing lint.
    - **K9:** storage reaches only its service's view, by Derive's `add`; `sumi-config`'s C2 rules; Task 11's and 14's boots.
    - **F1:** `/home` is `kurafsd`'s; homes are volumes; the homes node moved; `check_mode`.
    - **F2:** `ramfsd` is `/tmp` only.
    - **P11:** `kurafsd` is the second code-authority holder.
    - **A1:** the hashes live in `accountd`'s storage, and the retired set persists.
    - **A6:** `/admin/homes` is served by `kurafsd`.
    - **J9:** `keep_reserve`.
    
    Update the "As of" line.
  - **Hierarchy:** `/home`, `/etc`, `/var/log`, `/var/state` and `/var/private` now "Held by `kurafsd`"; `/admin/kurafs-storage` (`init`'s view only); `run/disk.img` is not a Sumi path, so it is not listed.
  - **Spec §23**, "Changed by the stage 3 build": one entry per decision above that the spec's text does not already say. These cover the RAM fallback, `adopt_node` and Derive's `add`, C4's marker, the commit cadence numbers, `OPENS_PER_APP`, `keep_reserve`, the stat ids, the second code-authority holder, the `/admin/homes` path kept, and the cursor widening.
  - **The rulings ledger** R49 onward (below) and the minors.
- [ ] **Step 2:** The controller runs three full `cargo xtask test`s and `cargo test -p sumi-kurafs --release --offline -- --ignored` on the final tree after the final review's fix wave (R48).
- [ ] **Step 3: Commit** `docs(kurafs): stage 3 close: invariants, hierarchy, spec §23, rulings, minors`.

---

## Rulings this plan makes (R49–R60)

Numbered after stage 2's R48. Rulings made during the build start at R61.

- **R49.** The no-pool fallback is a RAM Kura pool in `kurafsd`, not `ramfsd`'s `/home` (owner question; "The no-pool fallback").
- **R50.** One protocol task: `Open.mode`, `u64` cursors and `CROSS_DEVICE` together (Task 1).
- **R51.** `keep_reserve = yes`, a held job per node in `Children` (Task 4).
- **R52.** F1 is one function, `sumi_ramfs::check_mode`, used by both servers (K6).
- **R53.** `/home` is a listing of `home/*` volumes. Names are changed in it only through the homes protocol.
- **R54.** Commit cadence: 5 s, `BATCH_OPS` 64, `DIRTY_COMMIT_BLOCKS` 2048, `SYNC` drained and shared.
- **R55.** `make_home`'s "owns anything" scans `File` volumes only, and `/tmp` is not asked (retired uids persist).
- **R56.** Storage reaches its service through Derive's `add` and `Server::adopt_node`. The start handle is opened through the new view.
- **R57.** `accountd` writes through `.new` files and the `new.ready` marker (C4).
- **R58.** The homes admin node keeps `/admin/homes`.
- **R59.** `kurafsd` answers `GET_SNAPSHOT` by copy-and-freeze until stage 4. `CODE_AUTHORITY_HOLDERS` = `ramfsd`, `kurafsd`.
- **R60.** Only the timezone readers of `console.conf` move. `dispd` and `consoled` stay on `/boot` (they start before `kurafsd`).

## Rulings made during the build

- **R61.** Task 3's step 4 ("run `cargo xtask run` once, until the login prompt, and quit") is dropped. `run_disk` is proved by its host tests on temporary directories (`main_checkout_from_a_worktree`, `a_foreign_run_disk_is_kept_as_old`, `a_kura_run_disk_is_kept`). — A subagent cannot drive an interactive QEMU window, and the build should not make the owner's data file `dev/os/run/disk.img` outside the worktree; the owner's first run after the merge makes it, seeded. — Cost: the run path is untested end to end until the owner's first run.
- **R62.** `exit_after_commit N` (Task 8, test only) means: the process exits (code 0, line `stopping after commit {n} (test)`) right after its own N-th commit. It is armed only when `homes_from` made 0 homes at this start (so never on a disk's first boot) and the marker file `var/state/kurafsd/test-exit` is absent. `kurafsd` creates that marker in the change set just before that N-th commit, so a restarted instance never exits again. `kura.conf` uses `args = exit_after_commit 1`, because boot 2's first commit is the `NOTE_2` sync (boot 2 makes no change before it). The kura boot expects the line once and forbids a second. — The plan's "`kurafsd`'s second commit" was ambiguous (pool number or count), and a restarted instance with the same args would exit again. — Cost: one test-only file in `var/state` on the kura test disk.
- **R63.** The plan's R49 to R60 keep their numbers. Stage 2's ledger-only controller ruling R49 (a stale K3 step 4 line, and spec §23 entry 17's wrapping) is called "S2-R49" from now on, and its fix is made in Task 15 (docs). — The two R49s collide. — Cost: none.
- **R64.** The plan's R49 (the no-pool fallback is a RAM Kura pool in `kurafsd`, not `ramfsd`'s `/home`) departs from the owner's literal pick but keeps its intent: the system boots, `/home` works, it is lost at each start, and a line says so. Accepted. — Publication is static (`publish =` binds before the child runs, and `sumi-config` refuses overlapping publish paths), and views keep only paths that exist when derived (H2). So `ramfsd` keeping `/home` would need a second publication behind a switch and an `/etc` that is sometimes missing. — Cost: one memory-disk type (`MemDisk`) to replace if the owner wants the literal pick. Reported to the owner at the finish.
- **R65.** `sumi-proto`'s pre-existing clippy failure (`manual_is_multiple_of`, `privilege.rs:213`, a file no stage 3 task touches) does not block Task 1. It goes to "Minors left" and the final review's triage. — The toolchain's newer lint, not this change. — Cost: one lint line until fixed.
- **R66.** xtask edits are formatted by hand. Nobody runs `rustfmt` on `xtask/src/main.rs`, because it follows `mod` into `kibi.rs` and `std_toolchain.rs`, the stray files the owner has not decided on. This is in `implementer-rules.md`. — A format pass would rewrite files this stage does not own. — Cost: an xtask hunk slightly off rustfmt's style until a later format pass.
- **R67.** Task 2 commits on a green re-run after a full run whose only failure was ktest `tick_check_steals_from_a_busy_core` timing out (scheduler, untouched). The new flake is logged for the final review. — The failure is outside the task's code. — Cost: a scheduler regression found later (it would show again in later full runs).
- **R68.** Task 2's missing boot RED is accepted: the host RED shows the refusal failing before the code, and the boot line exists only with the new selftest case. — The boot line cannot exist without the code. — Cost: a boot check that never failed for the right reason (the reviewer checks it).
- **R69.** Implementers for the remaining tasks run on opus where the task builds a service or spans many crates (6, 7, 8, 10, 11, 12). — The sonnet implementer of Task 2 handed back twice without finishing. — Cost: more tokens per task.
- **R70.** Task 6's signature departures are accepted. `set_mode(from, path, ..)` and `unlink(dir, path, ..)` follow `sumi-ramfs` and the `SET_MODE` and `UNLINK` wire (the brief's "`sumi_ramfs::Fs`'s names and argument order" wins over its `set_mode(node, ..)`). Reads take `&mut self` because every `Pool` read does. `rename_between` is crate-private. — One shape across both servers. — Cost: an API rename in Task 8.
- **R71.** A full pool frees removed files' blocks only after the keep floor (spec K4: floor 4 when nearly full), so after `rm` on a full disk the room returns at the third commit, not "the next" as the plan's Task 7 step and Review Focus 4 said. The spec wins and the test asserts the real count. — K4 is the rule. — Cost: a user on a full disk sees `ENOSPC` twice more after freeing room (T7-m1, for the final review).
- **R72.** The volume name `service/NAME` is not a namespace path, so it needs no `docs/hierarchy.md` row. `/var/private/NAME` gets its row in Task 11 as the plan says. — The hierarchy lists paths only. — Cost: one hierarchy row added later.
- **R73.** The RAM fallback triggers only on `NOT_FOUND` from `open_blk0`, `NoGpt` (a blank disk), no Kura partition, `NotKura` and the unsupported-format error. `BUSY`, any other open status and `GptError::Damaged` take the error path (log, exit 5, restart). — A present disk must never be hidden behind an empty RAM `/home` (the plan's "`NotKura`-class" is read narrowly). — Cost: a disk with a damaged GPT but an intact pool makes `kurafsd` restart-loop instead of serving RAM; the owner sees it in the log.
- **R74.** The normal and `normal-nopool` boots' "login prompt" step is `console1  session handed to /admin/login`. — The normal image draws no prompt line of its own (`dispd`'s `screen N mark login` is test-image only), and "session handed to `logind`" is the strongest normal-image evidence. — Cost: the boot would pass with `logind` up but its prompt not drawn; the login boots still check the prompt.
- **R75.** `accountd` (Task 12) exits when its storage answers `PEER_CLOSED`, so `restart = always` gives it a fresh storage from the restarted `kurafsd`. `init` does not track `kurafsd` restarts. — It is the simplest rule that never leaves the account record on a dead mount, and it stays inside the service that owns the storage. — Cost: an `accountd` restart per `kurafsd` restart. Its `max_restarts` may run out if `kurafsd` crash-loops; then `kurafsd`'s own failure is the real problem and is logged.
- **R76.** A save error before the marker exists rolls back in memory and keeps serving. At or after the marker, `accountd` answers `IO` and exits 5, so the restart recovers through `store::load`. `store::save` also finishes a stale marker first. — Memory and disk must agree, and only `load` knows what the disk recovers to. — Cost: an `accountd` restart per failed late save (with a failed pool `kurafsd` is restarting anyway).
- **R77.** `accountd` exits 5 when its configured storage is unreadable at start, instead of serving `/boot`'s record. — Serving `/boot` would silently drop every account change made since the first boot and let them be overwritten. — Cost: no `accountd` (no logins) while storage is broken; the log names it.
- **R78.** `kura-image` is seeded like the normal build image (owner accounts through xtask's `accounts::source`, as the normal ESP already carries). — `kura-image` is the disk for the normal image. — Cost: the owner's hashes are in `target/sumi/kura.img`, as they are already in the ESP.
- **R79.** Task 14's account proof is `accountd  5 users, 6 groups (from storage)` plus `/etc/passwd` holding `carol:1003:1003:` (Sumi's `id` takes no operand). — The start line proves the record came from storage, and the passwd copy is written from it. — Cost: weaker than a name lookup; the RED (no saves) failed boot 2.
- **R80.** The commit-cadence and `SYNC` invariant is K-C1, not K5: the spec's K5 (`sys` sealed) is unbuilt and keeps its number. — Cost: a rename.
- **R81.** The final fix wave corrects the docs (A1, K9, K-C1, spec §23 entry 32 on §7.1) to say raw `/dev/blk0` is reachable by every view that keeps `/dev` whole, and adds a follow-up; giving `kurafsd` exclusive hold of `blk0` (or narrowing the `/dev` keeps and dropping `devdemo`'s `blk0` read) is left to the owner. — It changes the security model and the shipped configuration's views, which is the owner's call, and no user path reaches `/dev/blk0`. — Cost: until ruled, a compromised `ramfsd`, `devdemo`, `dispd`, `logind` or `privd` can read every hash and corrupt the pool.
- **R82.** T8-m3 and T10-m2 are closed: `kurafsd`'s exit 5 is logged `kurafsd crashed`, which every boot's fail list already names. — Cost: none.

## Minors left

(Filled by the controller from the reviews. Known now, for the final review's triage:)

1. `make_home`'s ownership scan walks every `File` volume (R55). On a large pool, an owner index would be needed. (The final fix wave made it, and the skeleton check, read a page at a time and stop at the answer, so a huge directory no longer makes `kurafsd` hold it whole: final review E.)
2. `storage = own SIZE` (§10.1's limit) is not built.
3. `dispd`'s and `consoled`'s settings (keyboard, hostname, scrollback) still come from `/boot/etc/console.conf` (R60).
4. Snapshots of home files are not charged to anyone's quota (Kura has no per-user quota yet).
5. `accountd` and `ramfsd` could use `keep_reserve` too. Only `kurafsd` (and the test `crashy`) do.
6. Spec §21 item 2's "never snapshotted" half for service volumes holds trivially because stage 3 has no snapshots; it belongs with stage 4's snapshots. (Its zeroing half is built: K-S1, `sumi-kurafs` `data.rs` and `volume.rs`.)
7. Spec §21 item 10 (`kurafsd`'s event record in `/var/state/kurafsd/events`) is not built. Pool events are logged only. It belongs with the `kura` tool (stage 5).

From the task reviews (the ids are those of the SDD minors file). Open items only: T1-m1 ... are
listed by task, and the ones Task 15 resolved in the docs (T6-m3, T9-m1, T9-m3, T10-m3, T11-m3,
T12-m4, T13-m1, T13-m2, T13-m3) are not here. Those marked "final fix wave" are for the final
review to decide.

Task 1:
8. T1-m1: comments over 100 columns: `sumi-posix` `calls.rs` (the `Modes` doc line), std `fs.rs:23` and the `OpenOptionsExt` note near line 26, std `ns.rs` (the `status_error` doc), `sumi-posix` `errno.rs` (the `from_status` doc).
9. T1-m2: the default `0o644` is defined three times (`sumi_rt::ns::CREATE_MODE`, std `ns::CREATE_MODE`, `sumi_ramfs::CREATE_MODE`); std cannot share a crate.
10. T1-m3: `OpenOptionsExt::mode` has no runtime test; a later boot task should create a file with a non-default mode through std.
11. T1-m4 (R65): `sumi-proto` clippy `manual_is_multiple_of` at `privilege.rs:213`, pre-existing.

Task 2:
12. T2-m1: `selftest.rs:1604-1615` `disk_write_needs_write_flag` checks only the status, not that sector 100 is unchanged (the host test covers the device never reached).
13. T2-m2: `sumi-blk` `submit_io` (about `lib.rs:590`): a non-writable client's malformed write gets `Invalid` before `AccessDenied` (the same order as the read-only-disk check).
14. T2-m3: the brief said `disk_write_needs_write_flag ok`; selftest's convention is `passed`, which is what was used.
15. T2-m4 (R67): a possible new flake: ktest `tick_check_steals_from_a_busy_core` timed out once (`process.rs:1102`).

Task 3:
16. T3-m1: a stale comment at `xtask/src/image.rs:316` names the removed `kura_boot_files` (now `boot_files`).
17. **Closed by the final fix wave** (`keep_run_disk` renames only a non-Kura disk, never over an existing `.old`, and leaves any other failure as it is). T3-m2 (final fix wave, owner data): `keep_run_disk` (`kura.rs:563`) renames to `.old` on any `open_pool` error, including a transient I/O or permission error on a good Kura disk, and a second failure would then replace that `.old`. Rename only for "not a Kura disk of this version" errors; refuse on I/O and permission errors.
18. T3-m3: `make_image` formats `run/disk.img` in place, so a Ctrl-C mid-format leaves a partial file (renamed to `.old` at the next run). Format to a temporary file and rename.
19. T3-m4: `devdemo` `main.rs:128`, a long filter line (cosmetic).
20. T3-m5: `main_checkout` (the real git call) has no test of its own; only `main_checkout_of` is tested (R61).
21. **Closed by the final fix wave** (the `if` is gone with T3-m2's fix). T3-m6: xtask clippy `collapsible_if` at `xtask/src/kura.rs:274`.

Task 4:
22. T4-m1: `supervise.rs` about 947-950, `Children::apply`: a failed `held_job` skips `start_child`, so `hooks.before_start`'s `extra` handles are not closed. Unreachable today: extras are drivers', and `keep_reserve` is for services only.
23. T4-m2: a failed `hold_reserve` counts as a crash toward `max_restarts` (consistent with a failed start). It needs a doc note.
24. T4-m3: held handles are never closed (`Children` has no `Drop`). Documented.
25. T4-m4: `keep_reserve` with `runs_in_leaf` (grants = job) would put the leaf under a reserve-0 instance. No config combines them.

Task 5:
26. T5-m1: `tests/volume.rs` about 312-323: `a_refused_create_moves_next_obj` makes a successful create before the commit, so it does not prove the refusal's own dirty flag persists the counter. Add refuse, commit, reopen, then a create whose id is highest + 1.
27. T5-m2: `dir.rs` about line 26: the module header "a refused call leaves the pool as it was" is now false for the moved counter. Add a note.
28. T5-m3: `dir.rs` about line 311: a `highest_obj` read error is returned instead of `Damaged` (untested).

Task 6:
29. T6-m1 (stage 4): nothing refuses writes in a `VolumeKind::Sealed` volume (`tree.rs:1446-1462`, `1604-1637`, `1742-1751`; the library neither). It cannot be reached in stage 3 (only `home/*`, `etc` and `var` are served). Before `/sys` is served, refuse every change in a sealed volume in the tree (spec K5).
30. T6-m2: `disk_damage_is_a_status` damages data blocks, not a volume-tree leaf. Add a damaged leaf with `lookup`, `stat` and `read_dir` answering `IO`.
31. T6-m4: a volume listing whose first entry (cookie 0) does not fit `max_bytes` answers (empty, 0), which is "end" (`tree.rs:1833-1834`).

Task 7:
32. T7-m1 (R71, final review): after `rm` on a full disk two more writes answer `NO_SPACE` (keep floor 4, K4). Consider `with_room` committing up to the floor when frees are pending.
33. T7-m2: `homes.rs:185` `make_home`'s undo discards `remove_volume`'s error (`let _ =`). `remove_volume` reserves with `Purpose::Freeing` and could be refused if earlier `Freeing` reservations used the margin, leaving a half home pending and a retry answering `EXISTS`. Let the library skip the reservation for a volume with `disk_root == None`, or return the undo's error.
34. T7-m3: a failed commit leaves `changed` and `first_change` set, so `commit_due` stays true and `next_commit_at` stays in the past. Make them false and `None` once `pool.is_failed()`, or have `kurafsd` not re-arm on a failed pool.
35. T7-m4: the derived volume uuid (pool uuid, name, now, last commit) repeats for a remove and remake at the same `now` within one commit. Mix in the new volume id or a counter.
36. T7-m5: Review Focus 5's test never commits the old home before removing it (the durable-secret path, `disk_root` `Some`, is not exercised). Add `fs.commit` after the put.

Task 8:
37. T8-m1: `main.rs:338-360`: the timer is not cancelled after a commit, so there is one useless wakeup per cycle.
38. **Closed in the docs by the final fix wave** (K-C1 now says what the code logs). T8-m2: a commit failing inside `with_room` logs no `commit {n} failed: ...` (plan line 263), only `the pool failed; stopping`, and the logged status is always `IO` (`Gone` and `Io` cannot be told apart).
39. **Closed, R82** (wrong premise: an exit 5 is logged `kurafsd crashed`, which the fail lists name). T8-m3: xtask's kura boot 2 `FAIL_ON` lists lack `kurafsd`'s exit-5 lines (`the pool failed`, `blk0: `); an unexpected exit 5 on boot 2 would look like the R62 restart.
40. T8-m4: `main.rs:366`: if `make_marker` fails, `kurafsd` still commits and stops (the restarted one would stop again; the Forbid catches it).
41. T8-m5: a possible boot-1 flake: the 5 s commit timer races xtask's kill after `uncommitted change made` on a loaded host.
42. T8-m6: no test covers the wire-level rights gates (`conn.rs:255`, `265`, `276`); Task 9's `Conn` split could make them host-testable.
43. T8-m7: flake: ktest `shared_load_out_of_memory_sweep` failed once in Task 8's run 1 (loader, untouched).
44. T8-m8: Sumi-target clippy for `kurafsd`'s `conn.rs` and `main.rs` was not run (Sumi clippy is not installed); only the host part is linted.

Task 9:
45. T9-m2: `open.rs`'s `ServerEntry` stand-in can drift from `sumi-rt`'s `serve::Conn` unnoticed (a comment names it).

Task 10:
46. T10-m1: `NORMAL_BOOT_FAIL_ON` (xtask `main.rs:746`) lacks `("kurafsd", "no pool on blk0")`, so a fallback on the normal boot waits out the 60 s timeout instead of failing fast.
47. **Closed, R82** (wrong premise, as T8-m3). T10-m2: `LOGIN_BOOT_FAIL_ON` and `FUDE_BOOT_FAIL_ON` lack `kurafsd`'s ` failed: ` (commit failed) line; the kura boots have it.
48. T10-m4: overlong doc lines in `sumi-ramfs` `lib.rs:3` (129) and `ramfsd` `main.rs:42` (125); a broken reflow at `user/conf/services.conf:144` ("K16). Its caps are").
49. T10-m5: xtask `zero_disk_is_all_zeros` reads the whole 64 MiB into memory.
50. T10-m6: `sumi_ramfs::Fs::make_file_as` is now dead code, and `ramfsd` keeps `ns = /boot /dev` (it may need less).

Task 11:
51. T11-m1: `supervise.rs:706-760`: the worst-case `init` stall per failed start is about 5 x `STORAGE_WAIT_NS` against a hung `kurafsd` (serving only `/boot`), per `accountd` restart.
52. T11-m2: after a `kurafsd` restart, running services' `/var/private/NAME` add and storage handle stay dead until the service restarts (R75 makes `accountd` restart; any later service with storage needs the same rule). In the follow-ups.
53. T11-m4: `serve.rs:244` and `:263`, and `kurafsd` `conn.rs:244`: the caller must read `next_key()` right before `adopt_node` (the plan fixed the signature to return `()`).
54. T11-m5: `sumi-config` `tests.rs:3136`: no test for a keep strictly inside the storage node (`/admin/kurafs-storage/x`); it is refused only through "below a published path".
55. T11-m6: `sumi-config` does not refuse a supervisor `bind` scope covering `STORAGE_NODE` (`/admin` or `/`); the same class exists for `/admin/homes`. No shipped config does it.
56. T11-m7: long lines in `sumi-config` `lib.rs:1206-1207`, the `kura.conf` `kurafsd` comment and the xtask `KURA_BOOT_2` doc.
57. T11-m8: only `cargo check` (not clippy) was reported for `init` and `sumi-rt`; `sumi-proto` clippy `privilege.rs:213` is R65.

Task 12:
58. T12-m1 (final fix wave, security-flavoured): `store.rs:84` `read_to_end` may reallocate past `metadata().len()`, leaving un-zeroed hash bytes in the freed buffer. Read at most `len`, or refuse a grown file.
59. T12-m2: `store.rs:165-168`: the `/etc` copies are rewritten in place, so a racing reader can see a short file (C4 step 6 allows it). In the follow-ups.
60. T12-m3: untested paths: the `(from /boot, no storage)` start and the R75 exit run in no boot. In the follow-ups.
61. T12-m5: the brief's `ParseError` for `parse_retired` is stale (it returns `files::Line`, like every other parser).
62. T12-m6: `xtask/src/accounts.rs` was listed in the brief but untouched (nothing needed it).
63. **Closed by the final fix wave** (every failed save undoes the change at once). T12-m7 (final fix wave): `program.rs` about lines 227-241: the `AfterMarker` and `BrokenPipe` branches answer `IO` without `undo()`. Until the loop's exit check, a query or verify in the same drain could see the unsaved change, and the comment says the failing change is not kept. Call `self.undo()`.
64. T12-m8: a long doc line in `accountd` `main.rs`.

Task 13:
65. T13-m4: no boot step pins `/var/private` empty in a session (`ls /var/private` expecting nothing).
66. T13-m5: the e1 and e2 boot steps had no separate RED; the xtask `main.rs` was hand-formatted (R66).

Task 14:
67. T14-m1: p4 (`cat /etc/passwd` giving `carol:1003:1003:`) plus `5 users, 6 groups (from storage)` proves persistence; an `ls -l /home` owner check would be an independent second proof (optional).
68. T14-m2: p7 `carol` is a substring match (fine with `5 homes (0 made)`).
69. T14-m3: the RED stopped at the `5 users` Seen, so the p4 step itself was never exercised in RED.
70. **Closed by the final fix wave** (`sudo ls -a /var/private > /tmp/p3.ls && cat /tmp/p3.ls | wc -l > /tmp/p3.out || echo ls-failed > /tmp/p3.out`). T14-m4 (final fix wave): p3 no longer checks `sudo ls`'s exit status: a missing or refused `/var/private` would list nothing and pass. Add a `test -d` marker.
