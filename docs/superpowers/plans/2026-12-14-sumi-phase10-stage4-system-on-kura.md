# Sumi Phase 10, Stage 4 (the system on Kura) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `/sys`, `/bin`, `/usr` and `/applications` come from the Kura pool on `blk0`. Programs are shared frozen versions. The boot module shrinks to the early set, and the rest starts from a second configuration on the sealed `/sys`. A boot with no pool stops on the log screen with a message. Only `kurafsd` can reach the raw disk.

**Architecture:** Four parts and a docs task.
- **A: the ground (Tasks 1–3).**
  - The `/dev` keeps narrow and `sumi-config` guards the raw disk (R81).
  - Sealed volumes refuse every change in `sumi-kurafs-serve` (K5).
  - The library's inode gains a data generation, which makes a version's identity.
- **B: frozen versions (Tasks 4–5).**
  - The serve crate gets a host-tested version cache and the request rules.
  - `kurafsd` makes one frozen object per version, charged to two quotas of its own, and serves `/usr` and `/applications`.
- **C: the system on Kura (Tasks 6–10).**
  - xtask writes the `sys` volume.
  - `kurafsd` takes `/sys` and `/bin` from `sysfsd`.
  - `init` and `supervisor` read a second configuration from `/sys`.
  - Four services move out of the boot module.
  - The system image, `sysfsd` and the second Limine module retire.
- **D: the user's side (Tasks 11–12).**
  - The pool-less stop.
  - The library search order, `PATH`, and `sudo` loading code only from `/sys/lib`.

Task 13 is the docs task.

**Tech Stack:**
- Rust 1.98 (workspace toolchain).
- `sumi-kurafs` and `sumi-kurafs-serve` are `no_std` + `alloc`, host-tested on `sumi_kurafs::sim::SimDisk`.
- `kurafsd`, `logind`, `privd`, `stdfs` and `dispd` are `user-std` programs.
- `init`, `supervisor` and `sumi-rt` are `no_std` user programs.
- xtask is host `std`.
- musl's run-time linker reads `/sys/etc/ld-musl-x86_64.path`.

**Spec:** `docs/superpowers/specs/2026-12-11-sumi-phase10-kurafs-design.md`. Sections used:
- §5.1 (volumes), §7.1–§7.4 (`kurafsd`, the protocol, frozen versions, restart), §8.3 (the boot module, two-stage configuration), §9 (sealed `sys`, xtask writes it, library order, `PATH`);
- §17 (K5; the entries to amend when `/sys` moves), §19 (stage 4), §23 (entries 4, 19, 26, 32).

**Owner's decisions, binding (2026-12-14):**
1. R81 is settled by narrowing the views. Only `kurafsd`'s view keeps `/dev/blk0`. `sumi-config` refuses any other view that keeps it or the whole of `/dev`. This lands first.
2. A boot with no usable pool stops with a message. There is no safety net: SYSIMG and `sysfsd` retire, and `/sys` and `/bin` come only from Kura.
3. Stage 6 builds the rescue console, rescue login and repair. Stage 5 builds the `kura` tool, snapshots and limits. Stage 4's boot module is §8.3's list minus what only rescue needs.

**A session running alongside:** the `sudo shutdown` work runs on branch `claude/shutdown-5ed232` and also touches `user/init/src/main.rs` and `user/conf/services.conf`. This plan keeps its `init` change in a new module, `user/init/src/system.rs`, plus at most 20 lines in `main.rs` (R100). Its `services.conf` changes move whole node blocks. Whichever branch merges second rebases.

## Global Constraints

- **Standing rules.**
  - Never push, never merge.
  - `--offline` on every cargo command.
  - Never read, print or copy `conf/accounts.local` or `conf/doom.local`.
  - Never `git stash`. Work only in `.worktrees/phase10-stage4` (branch `phase10-stage4`). Never touch another worktree.
  - Stage files by explicit path.
  - Commits end with the co-author trailer of the model that wrote them.
- **Formatting.**
  - `cargo fmt -p <package>` for each root-workspace package you touched. Never at the root, and never on xtask.
  - For `user-std` packages: `cargo fmt --manifest-path user-std/Cargo.toml -p <package>`.
  - xtask: `rustfmt --edition 2024 <file>` on the xtask files you edited, except `xtask/src/main.rs`, which is formatted by hand (R66).
- **`cargo xtask`.**
  - Before every run, `pgrep -x xtask`. If one is running, wait; if it is still running after 30 minutes, report BLOCKED. Never run while another one runs.
  - One full `cargo xtask test` per task that changes boot behaviour or xtask. A boot task may show its RED with `cargo xtask test --boots` (R35).
  - Three full runs only at stage close, on the final tree, after the final review's fix wave.
- **Test commands.**
  - Root-workspace host crates: `cargo test -p <crate> --offline`.
  - `user-std` host tests: `cargo test --offline --manifest-path user-std/Cargo.toml --target-dir target/user-std-host -p <package>`.
  - Clippy: `cargo clippy -p <package> --offline --no-deps -- -D warnings` for root packages; `user-std` packages through xtask's build.
- **Every new test is seen failing once (RED) before it passes.** The task report quotes the failure. A boot test's RED is its script failing before the code exists.
- **K8 holds.** `sumi-kurafs` and `sumi-kurafs-serve` deny `clippy::indexing_slicing` outside tests. A disk's contents never panic them.
- **Names and gates.**
  - Never gate an action on uid 0 (xtask's `no_uid_gates` check). Authority comes from views and handles. A volume's owner is a property of the volume.
  - Services get descriptive names.
  - Every new path goes into `docs/hierarchy.md` in the task that first uses it.
- **Paces.** Only Critical and Important review findings block a task. Minors go to "Minors left" and the stage fix wave.
- **Boot time.** Every boot stays under 80 s (phase 7.6 Task 8). A task that pushes one over reports it, with the boot's time before and after.

### Fixed names and numbers (used verbatim)

**The raw disk (Task 1)**
- `sumi_config::RAW_DISK: &str = "/dev/blk0"` and `sumi_config::DISK_HOLDER: &str = "kurafsd"`.
- Config key `raw_disk = yes`: any node kind; refused in a configuration that has a node named `kurafsd`, and on `kurafsd` itself.
- `sumi_rt::supervise::KEEP_WAIT_NS: u64 = 5_000_000_000`.
- The `/dev` keeps, in every configuration that has them:

  | node | keeps of `/dev` |
  |---|---|
  | `dispd` | `/dev/kbd0 /dev/mouse0 /dev/rtc0` |
  | `kurafsd` | `/dev/blk0 /dev/rtc0` |
  | `ramfsd`, `logind`, `privd` | `/dev/rtc0` |
  | services boot: `tests`, `devdemo`, `selftest` | unchanged, plus `raw_disk = yes` |

**Versions (Tasks 3–5)**
- `sumi_kurafs::Stat::data_gen: u64`. It is stored in `TY_INODE` bytes 57..65, little-endian, so 20 reserved bytes remain (65..85). `write` and `set_size` add 1 to it. Pools written before this read 0.
- `sumi_kurafs_serve::versions`:
  - `SYS_VERSION_FRAMES: u64 = 8192` (32 MiB) and `SHARED_VERSION_FRAMES: u64 = 2048` (8 MiB);
  - `SYS_VERSIONS_MAX: usize = 1536` and `SHARED_VERSIONS_MAX: usize = 256`;
  - `POOL_WORKING_FRAMES: u64 = 4096` (B-tree cache, dirty blocks, heap).
- `kurafsd`'s frame bound, a const assertion in `user-std/kurafsd/src/versions.rs`:
  `CONN_FRAMES + 2 * (SYS_VERSION_FRAMES + SHARED_VERSION_FRAMES) + POOL_WORKING_FRAMES <= 32768`,
  where `CONN_FRAMES = OPENS_PER_APP * CONN_COST_MAX * 64 / 4096`. The factor 2 is "two lives": a restart's predecessor's versions stay charged while programs map them (R88).
- Handle bound, also a const assertion: `SYS_VERSIONS_MAX + SHARED_VERSIONS_MAX <= HANDLE_TABLE_MAX / 2`.

**Mounts (Tasks 5, 7)**
- `kurafsd`'s `publish` line, final form:
  `publish = sys:/sys bin:/bin usr:/usr applications:/applications home:/home etc:/etc var:/var admin:/admin/homes storage:/admin/kurafs-storage`
- `bin` is `sys`'s directory `bin`. `usr` and `applications` are volume roots.
- `USR_DIRS: &[&str] = &["local", "local/bin", "local/lib", "bin", "lib"]`, made in volume `usr` (`0/0/0o755`) when missing, by xtask's new pools and every `sync_sys`.

**xtask (Task 6)**
- `image::SysFile { path: String, mode: u16, data: Vec<u8> }` and `image::Image { kernel, initrd, sys: Option<Vec<SysFile>>, seed }`.
- `kura::sync_sys(path: &Path, files: &[SysFile], now: u64) -> Result<SyncReport, String>` and `kura::SyncReport { written: usize, removed: usize, kept: usize }`.
- `kura::SYNC_RETRIES: u32 = 8`.
- `kura::KURA_DISK_BYTES: u64 = 128 << 20`. `RUN_DISK_BYTES` stays `256 << 20`.
- `run`'s line: `xtask: run/disk.img: /sys synced ({written} written, {removed} removed, {kept} kept)`.

**Two stages (Tasks 8, 9)**
- `sumi_config::BOOT_CONFIG: &str = "/boot/etc/services.conf"` and `sumi_config::SYSTEM_CONFIG: &str = "/sys/etc/services.conf"`.
- `sumi_config::SYS: &str = "/sys"`.
- `sumi_config::two_stage(first: &str, second: &str) -> Result<(Config, Config), ConfigError>`.
- `init`: `system::SYSTEM_WAIT_NS: u64 = 30_000_000_000` and `system::SYSTEM_CHILDREN_KEY: u64 = CHILDREN_KEY + 0x1_0000`.
- Sources:
  - `user/conf/services.conf` holds stage 1;
  - `user/conf/services-system.conf` holds stage 2 (it is `/sys/etc/services.conf` in the Normal and Doom images);
  - `user/testconf/login.conf` and `user/testconf/login-system.conf` are the same for the Login image.
- Stage 1 (shipped): `devd`, `dispd`, `logscreen`, `kurafsd`.
- Stage 2 (shipped): `accountd`, `ramfsd`, `logind`, `privd`, the `consoles` supervisor and `console1`–`console5`. Login adds `checker` and `verifytest`.
- Moved programs: `/sys/services/accountd`, `/sys/services/ramfsd`, `/sys/services/logind`, `/sys/services/privd` (`Where::Sys`, `services/NAME`, mode 0755, `In::Sessions`).

**Lines (tag first)**
- `init`: `second stage: {n} services from /sys/etc/services.conf` and `no system on Kura ({status}); nothing more to start`.
- `kurafsd`: `serving /sys /bin /usr /applications` (after `pool on blk0 at commit`), and `no Kura pool on blk0 ({why}); nothing to log in to until the rescue console`. The second replaces `no pool on blk0 (`.
- Kernel: `boot modules in place: ramdisk {} pages, paid by no job ({} used)`.

**Library order and `PATH` (Task 12)**
- `LINKER_PATH_FILE = ("etc/ld-musl-x86_64.path", b"/sys/lib\n/usr/local/lib\n/usr/lib\n")`.
- `PATH` = `/bin:/usr/local/bin:/usr/bin` in `user-std/logind/src/dialogue.rs` and `user-std/privd/src/lib.rs`.

## Review Focus

1. **A program in a home is rewritten while it runs.** The running program keeps the old bytes, and the next start runs the new ones. Pinned in Task 5 (`stdfs` `snapshot_new_version`, and the `fude-code` steps that overwrite a running program in a home now run on shared versions).
2. **One file, two names: `/bin/X` and `/sys/bin/X`.** They are one version: the same `file_id`, and slices that do not double the charge. Pinned in Task 7 (`stdfs` `bin_and_sys_bin_agree`).
3. **A `run/disk.img` from stage 3.** It has an empty `sys`, no `/usr` directories, and a home of the owner's. `cargo xtask run` must bring it up without losing the home. Pinned in Task 6 (`sync_on_a_stage3_pool`).
4. **A device node bound late, or never.** `dispd` keeps `/dev/kbd0` while `devd` is still loading `i8042`. A missing mouse must fail only `dispd`'s start, after `KEEP_WAIT_NS`, with a line naming the path, and must never hang `init` (which serves `/boot`). Pinned in Task 1 (`keep_wait_*` host tests, and the consoles boot).
5. **A pool-less boot with a user at the keys.** The log screen stays in front with `kurafsd`'s line on it; switching screens works; nothing waits forever. Pinned in Task 11 (`dispd` `log_screen_until_console_one`, and the `normal-nopool` boot).

---

### Task 1: Only `kurafsd` reaches the raw disk (R81)

**Files:**
- Modify: `docs/superpowers/plans/2026-12-14-sumi-phase10-followups.md` (pre-flight, step 1)
- Modify: `crates/sumi-config/src/lib.rs`, `crates/sumi-config/src/tests.rs`
- Modify: `user/sumi-rt/src/supervise.rs` (keep-wait)
- Modify: `user/conf/services.conf`, `user/testconf/login.conf`, `user/testconf/consoles.conf`, `user/testconf/kura.conf`, `user/testconf/services.conf`
- Modify: `docs/hierarchy.md` (`/dev/blk0`'s row: "held by `kurafsd`'s view alone")

**Interfaces:**
- Produces:
  - `sumi_config::RAW_DISK` and `DISK_HOLDER`;
  - `Node::raw_disk: bool`;
  - `ConfigError` messages that contain `raw disk`;
  - `sumi_rt::supervise::KEEP_WAIT_NS`;
  - `fn missing_keeps(keeps: &[&str], listed: impl Fn(&str, &str) -> Option<bool>) -> Option<String>` in `supervise.rs`. It returns the first kept path whose parent's listing lacks its last name. `listed(dir, name)` is `None` when the directory cannot be read yet.

- [ ] **Step 1: Pre-flight scan of the follow-ups' "Stage 4" section.**
  - Read `## Stage 4: snapshots, quota, sealed volumes` in `docs/superpowers/plans/2026-12-14-sumi-phase10-followups.md`.
  - Under it, add a line per item saying where it goes:
    - R81 → this task;
    - sealed volumes take writes → Task 2;
    - `GET_SNAPSHOT` by copy → Task 5;
    - service volumes kept out of snapshots → moves to `## Stage 5`, since snapshots are stage 5 (owner's decision 3);
    - snapshots of home files charged to no one → moves to `## Stage 5` (Kura snapshots and limits). A frozen version's charge is settled here by R88.
    - `make_home`'s scan → moves to `## Stage 5` (limits). It needs an owner index; nothing in stage 4 makes it worse.
  - Also mark T10-m1 (`NORMAL_BOOT_FAIL_ON` lacks the no-pool line) → Task 11.
  - Commit this on its own: `docs(followups): stage 4 pre-flight, where each item goes`.

- [ ] **Step 2: Settle the scope question.**
  - In `crates/sumi-ns/src/server.rs`, `open` resolves through `c.view` (line ~609) and `bind_scope` builds its connection on the same `c.view`. So a bind scope limits binds, never widens opens.
  - Add a test that pins this: `scope_holder_opens_only_in_its_view` in `crates/sumi-ns`. A `BindScope` connection on `/svc`, whose view lacks `/dev`, opening `/dev/blk0` is `NOT_FOUND`.
  - The rule below therefore needs no `bind` clause. Record this in R85.

- [ ] **Step 3: Write the failing `sumi-config` tests** in `crates/sumi-config/src/tests.rs`:
  - `raw_disk_kept_only_by_kurafsd`: a config where `dispd` has `ns = /boot /dev/blk0` is `Err` with a message containing `raw disk`. The same holds for `/dev`, for `/`, and for a path below `/dev/blk0`. `kurafsd` with `/dev/blk0` is `Ok`.
  - `kurafsd_may_not_keep_dev_whole`: `kurafsd` with `ns = /boot /dev` is `Err`.
  - `raw_disk_yes_only_without_kurafsd`:
    - `raw_disk = yes` on `devdemo` in a config with no `kurafsd` is `Ok`, and `devdemo` may keep `/dev`;
    - the same line in a config that has `kurafsd` is `Err`;
    - `raw_disk = yes` on `kurafsd` itself is `Err`.
  - `shipped_views_keep_no_raw_disk`: every shipped and test configuration (the `include_str!` list at tests.rs:838–858) parses and checks.
- [ ] **Step 4: Run and see them fail.** `cargo test -p sumi-config --offline`. Expected: FAIL. The first three because nothing refuses; the last fails only after step 8 adds `raw_disk` to `user/testconf/services.conf` (an unknown key until step 5); run it again then.
- [ ] **Step 5: Implement in `crates/sumi-config/src/lib.rs`.**
  - Parse `raw_disk = yes` into `Node::raw_disk`.
  - In `Config::check`, refuse any `ns` entry that equals `/`, equals `/dev`, or equals or lies below `RAW_DISK`, unless:
    - the node is `DISK_HOLDER` and the entry is exactly `RAW_DISK`; or
    - the node has `raw_disk` (and no node named `DISK_HOLDER` exists in the config).
  - A child's view is derived from its supervisor's, so the `tests` supervisor needs `raw_disk` too.
- [ ] **Step 6: Write the keep-wait host tests** in `user/sumi-rt` (its host test module), against `missing_keeps`:
  - `keep_wait_finds_a_missing_node`: keeps `["/boot", "/dev/kbd0"]` with `/dev` listing `rtc0` only returns `Some("/dev/kbd0")`.
  - `keep_wait_all_present`: returns `None`.
  - `keep_wait_unreadable_parent`: a parent that is not listable yet counts as missing.
- [ ] **Step 7: Implement the wait** in `supervise.rs`'s start path, before the view is derived.
  - Loop:
    1. Compute `missing_keeps` from `read_dir` of each kept path's parent through `ctx.view`. Never open the node itself: `kbd0` has one reader (D3), and a `blk0` open makes a client.
    2. If something is missing, wait 50 ms and retry, up to `KEEP_WAIT_NS`.
  - Wait through `ctx.wait` when it is `Some`, so `init` keeps serving `/boot` and `devd` can load its drivers; otherwise sleep.
  - When the time runs out, the start fails as a NOT_FOUND start does today. The supervisor's restart policy applies, with the log line `cannot start {name}: {path} not bound after 5 s`.
- [ ] **Step 8: Narrow the configurations** to the table under "Fixed names". Add `raw_disk = yes` to `tests`, `devdemo` and `selftest` in `user/testconf/services.conf`. Grep every `.conf` under `user/` for `ns = .*\/dev( |$)` and confirm none is left outside the services boot.
- [ ] **Step 9: Run and see the tests pass.**
  - `cargo test -p sumi-config --offline` and `cargo test -p sumi-ns --offline`.
  - The `sumi-rt` host tests.
  - Clippy on `sumi-config`.
- [ ] **Step 10: Full run.** `cargo xtask test`. Every boot passes; the consoles, login and normal boots now start `dispd` on narrowed keeps.
- [ ] **Step 11: Commit.**
  ```bash
  git add crates/sumi-config/src/lib.rs crates/sumi-config/src/tests.rs <the sumi-ns test file holding scope_holder_opens_only_in_its_view> user/sumi-rt/src/supervise.rs user/conf/services.conf user/testconf/login.conf user/testconf/consoles.conf user/testconf/kura.conf user/testconf/services.conf docs/hierarchy.md
  git commit -m "feat(config): only kurafsd's view keeps /dev/blk0; views keep only the devices they use (R81)"
  ```

### Task 2: Sealed volumes refuse every change (K5)

**Files:**
- Modify: `crates/sumi-kurafs-serve/src/tree.rs`
- Test: `crates/sumi-kurafs-serve/src/tests/tree.rs`

**Interfaces:**
- Produces: `Fs::sealed(&mut self, vol: VolId) -> Result<bool, Status>`. It caches each volume's `VolumeKind` (volumes are not re-kinded while `kurafsd` runs).

- [ ] **Step 1: Write the failing tests** in `tests/tree.rs`, on a pool with a `Sealed` volume `sys` holding `bin/tool` (written through the library, as xtask does):
  - `sealed_open_for_change_denied`: `open` of `bin/tool` with `WRITE`, with `CREATE`, with `TRUNCATE` and with `EXCLUSIVE`, each as uid 0 and as uid 1000, is `ACCESS_DENIED`. Opening a missing `bin/new` with `CREATE` is `ACCESS_DENIED`, not `NOT_FOUND`.
  - `sealed_changes_denied`: `mkdir`, `unlink`, `set_mode`, `set_mtime`, `write` and `set_size` in or on `sys` are `ACCESS_DENIED`. A `rename` within `sys` is `ACCESS_DENIED`.
  - `sealed_cross_volume_rename_stays_cross_device`: a `rename` from `home/a` into `sys` is `CROSS_DEVICE`.
  - `sealed_reads_unchanged`: `open` for read, `read`, `stat` and `read_dir` work as before.
  - `library_writes_sealed`: `pool_mut().write` on `sys` still works (xtask's path).
- [ ] **Step 2: Run and see them fail.** `cargo test -p sumi-kurafs-serve --offline sealed`. Expected: the open and changes tests FAIL with `Ok`.
- [ ] **Step 3: Implement.** Check `Fs::sealed` first in `open` (before the lookup, when the flags ask for a change), `mkdir`, `unlink`, `rename` (after the cross-volume check), `set_mode`, `set_mtime`, `write` and `set_size`.
- [ ] **Step 4: Run and see them pass.** Run the crate's tests and clippy.
- [ ] **Step 5: Commit.** `fix(kurafs-serve): a sealed volume refuses every change (K5, T6-m1)`, staging `crates/sumi-kurafs-serve/src/tree.rs` and `crates/sumi-kurafs-serve/src/tests/tree.rs`.

### Task 3: A file version's identity: the data generation

**Files:**
- Modify: `crates/sumi-kurafs/src/object.rs` (the `TY_INODE` encoding and `Stat`), and the `write`/`set_size` paths
- Test: the crate's object tests (the file next to the inode tests; same module)
- Modify: `crates/sumi-kurafs-serve/src/tree.rs` (`Stat` gains `data_gen`)

**Interfaces:**
- Produces:
  - `sumi_kurafs::Stat::data_gen: u64`;
  - `sumi_kurafs_serve::Stat::data_gen: u64`;
  - the version key `(VolId, ObjId, data_gen)`.

- [ ] **Step 1: Write the failing tests.**
  - `data_gen_starts_at_zero`: a new file's `data_gen` is 0.
  - `write_raises_data_gen`: each `write` adds 1, a zero-length write included.
  - `set_size_raises_data_gen`: growing and shrinking each add 1.
  - `metadata_keeps_data_gen`: `set_mode`, `set_owner`, `set_mtime` and a rename leave it alone.
  - `data_gen_survives_commit_and_reopen`: it is the same after a commit and a fresh `Pool::open` on the same `SimDisk`.
  - `old_inode_reads_zero`: an inode encoded with zeros in bytes 57..85 decodes `data_gen` 0, and the reserved tail 65..85 round-trips.
- [ ] **Step 2: Run and see them fail.** `cargo test -p sumi-kurafs --offline data_gen`. Expected: a compile error (`no field data_gen`).
- [ ] **Step 3: Implement.**
  - Store the field little-endian at bytes 57..65; the reserved tail shrinks to 20 bytes.
  - `write` and `set_size` add 1 with `wrapping_add`.
  - Expose it on both `Stat`s.
  - The format version does not change: R87 says why.
- [ ] **Step 4: Run and see them pass.** Run the crate's tests (the power-cut and fuzz suites included), `-p sumi-kurafs-serve`, clippy on both, and the xtask host tests (xtask reads pools): `cargo test -p xtask --offline`.
- [ ] **Step 5: Commit.** `feat(kurafs): a file's data generation names its version (R87)`.

### Task 4: The version cache and the request rules (serve crate)

**Files:**
- Create: `crates/sumi-kurafs-serve/src/versions.rs`
- Modify: `crates/sumi-kurafs-serve/src/lib.rs` (module), `crates/sumi-kurafs-serve/src/tree.rs` (`Fs::version_of`)
- Test: `crates/sumi-kurafs-serve/src/tests/versions.rs` (add to `tests/mod.rs`)

**Interfaces:**
- Produces:
  - `pub struct VersionKey { pub vol: VolId, pub obj: ObjId, pub data_gen: u64 }`
  - `pub enum Budget { Sys, Shared }`
  - `pub enum Ask { Slice, Snapshot }`
  - `pub struct Version { pub key: VersionKey, pub budget: Budget, pub size: u64 }`
  - `Fs::version_of(&mut self, node: Node, who: &Who, ask: Ask) -> Result<Version, Status>`
  - `pub struct Versions<H>` with:
    - `new() -> Self`
    - `get(&mut self, key: &VersionKey) -> Option<&H>` (marks it most recently used)
    - `insert(&mut self, v: &Version, handle: H) -> Vec<H>` (returns the handles to close: an older generation of the same `(vol, obj)`, and the least recently used shared versions beyond `SHARED_VERSIONS_MAX`)
    - `evict_shared(&mut self) -> Option<H>` (the least recently used shared version)
    - `full(&self, budget: Budget) -> bool` (`Sys` at `SYS_VERSIONS_MAX` entries; `Shared` never full: it evicts)
  - The constants under "Fixed names".

- [ ] **Step 1: Write the failing tests.**
  - `version_rules` in `tests/versions.rs`, on a pool with `sys` (Sealed; `bin/tool` 0755 and `lib/libc.so` 0644) and a home `home/a` (`prog` 0755 and `note` 0644, owner 1000):
    - `Slice` on `sys/lib/libc.so` as uid 1000 is `Ok` with `Budget::Sys`: any readable file, no x bit (N11).
    - `Slice` on `home/a/prog` is `UNSUPPORTED`.
    - `Snapshot` on `home/a/prog` as 1000 is `Ok` with `Budget::Shared`.
    - `Snapshot` on `home/a/note` is `ACCESS_DENIED`: the x rule, F1 unchanged.
    - `Snapshot` on `sys/bin/tool` is `Ok` with `Budget::Sys`.
    - A directory is `UNSUPPORTED`.
    - After a `write` to `prog`, the key's `data_gen` differs.
  - `cache_same_key_same_handle`: insert, then `get` returns it; a different `data_gen` misses.
  - `cache_new_generation_drops_old`: inserting gen 2 of `(v, o)` returns gen 1's handle.
  - `cache_shared_lru`: inserting `SHARED_VERSIONS_MAX + 1` shared versions returns the first one's handle; a `get` refreshes a version.
  - `cache_sys_never_evicted`: `evict_shared` never returns a `Sys` version, and `full(Budget::Sys)` is true at `SYS_VERSIONS_MAX`.
- [ ] **Step 2: Run and see them fail.** `cargo test -p sumi-kurafs-serve --offline versions`. Expected: a compile error.
- [ ] **Step 3: Implement.**
  - `versions.rs` uses `BTreeMap` plus a use counter for the LRU; no `HashMap` (no_std).
  - `Fs::version_of` checks:
    - `Ask::Slice` → the volume is `sys` (by name) and F1's read check, else `UNSUPPORTED`;
    - `Ask::Snapshot` → `snapshot_allowed`.
  - It returns the key from `stat` (`file_id` and `data_gen`) and the budget from the volume (`sys` → `Sys`, every other → `Shared`).
- [ ] **Step 4: Run and see them pass.** Run the crate's tests and clippy.
- [ ] **Step 5: Commit.** `feat(kurafs-serve): frozen versions' cache and request rules (R88, R89)`.

### Task 5: `kurafsd` serves shared frozen versions; `/usr` and `/applications`

**Files:**
- Create: `user-std/kurafsd/src/versions.rs` (`VersionStore`)
- Modify: `user-std/kurafsd/src/conn.rs` (`snapshot`, a new `slice` arm; `make_snapshot` stays as the fallback), `user-std/kurafsd/src/open.rs` (`TREE_NODES` gains `usr` and `applications`), `user-std/kurafsd/src/main.rs` (quotas at start)
- Modify: `crates/sumi-config/src/session_view.rs` (`KEEP` gains `/usr` and `/applications`), the `logind` and `privd` `ns` lines in `user/conf/services.conf` and `user/testconf/login.conf`, and `kurafsd`'s `publish` (adding `usr:/usr applications:/applications`)
- Modify: `xtask/src/kura.rs` (`USR_DIRS` made in new pools)
- Modify: `user-std/stdfs/src/main.rs` (new cases)
- Modify: `docs/hierarchy.md` (`/usr`, `/usr/local/*`, `/applications`: served by `kurafsd`)

**Interfaces:**
- Consumes: Task 4's `Versions`, `Version`, `Ask` and `Fs::version_of`; Task 3's `data_gen`.
- Produces: `VersionStore::new() -> Result<VersionStore, Status>`, which makes two quotas with `quota_create(SYS_VERSION_FRAMES)` and `quota_create(SHARED_VERSION_FRAMES)`, and `VersionStore::get(&mut self, fs: &mut Fs<D>, v: &Version, node: Node) -> Result<Handle, Status>`, which returns a duplicate of the version with `VMO_FROZEN_RIGHTS`. The tree's `/usr` and `/applications`.

- [ ] **Step 1: Write the failing `stdfs` cases** in `user-std/stdfs/src/main.rs` (it runs in a boot whose user has a home; the implementer finds which by `snapshot_rules`):
  - `snapshot_shared`:
    - Write an x file of 3 pages in the home.
    - `GetSnapshot` it twice, each with a fresh client quota of 3 pages.
    - Both quotas report `quota_used` 0, and the two answers' sizes match.
  - `snapshot_new_version`:
    - Hold the first handle and rewrite the file with other bytes.
    - A new `GetSnapshot` reads the new bytes, while the held handle still reads the old.
    - The new one costs its client quota 0.
  - `usr_is_there`: `/usr/local/bin`, `/usr/local/lib`, `/usr/bin`, `/usr/lib` and `/applications` exist. A plain user's `create` in `/usr/bin` is `ACCESS_DENIED` (F1: owned by 0, mode 0755, no root gate involved).
- [ ] **Step 2: Run and see them fail.** `cargo xtask test --boots` with the `stdfs` boot. Expected: `snapshot_shared` fails with `quota_used` 3.
- [ ] **Step 3: Implement `VersionStore::get`.**
  1. Look the key up in the cache.
  2. On a miss, make the version: `vmo_create_charged(budget's quota, pages)`, `fill`, `vmo_freeze(code, vmo)`. The code authority is held already.
  3. On `NoMemory` for `Shared`: close `evict_shared()`'s handle and retry once. For `Sys`, or after the retry, answer `NO_SPACE`.
  4. Insert, and close what `insert` returns.

  In `conn.rs`:
  - `GET_SNAPSHOT` tries `VersionStore::get`. On `NO_SPACE`, or `full(Sys)`, it falls back to `make_snapshot` (today's copy on the client's quota, R59). A start never fails for lack of `kurafsd`'s budget.
  - `GET_SLICE` uses `version_of(.., Ask::Slice)` and answers the handle with `VMO_SLICE_RIGHTS`, or `UNSUPPORTED` when there is no budget (std then asks `GET_SNAPSHOT`).
  - `GET_VMO` stays `UNSUPPORTED`.
  - Add the two const assertions from "Fixed names" in `versions.rs`.
- [ ] **Step 4: Implement `/usr` and `/applications`.**
  - Add `usr` and `applications` to `TREE_NODES` as volume roots.
  - Add them to `kurafsd`'s `publish` line, to the `logind` and `privd` `ns` lines, and to `session_view::KEEP`. The tests `privd_view_covers_the_session_keep_list` and `session_keeps_sys_and_bin` must keep passing.
  - `kura::make_image` makes `USR_DIRS` in `usr` for new pools.
  - Host test in `xtask/src/kura.rs`: `new_pool_has_usr_dirs`.
- [ ] **Step 5: Run and see them pass.**
  - Host: `-p sumi-config`, `-p sumi-kurafs-serve`, `cargo test -p xtask --offline new_pool_has_usr_dirs`.
  - Then the full `cargo xtask test`. The `fude-code` boot's "overwritten while it runs" steps pass unchanged (those in a home now on shared versions): Review Focus 1.
- [ ] **Step 6: Commit.** `feat(kurafsd): one frozen version per file version, charged to kurafsd; /usr and /applications (R88–R91)`, staging each file above by path.

### Task 6: xtask writes the `sys` volume

**Files:**
- Modify: `xtask/src/image.rs` (`SysFile`, `sys_files`, `Image.sys`; `Image.sysimg` and the system image stay alongside until Task 10 removes them)
- Modify: `xtask/src/kura.rs` (`sync_sys`, `SyncReport`, `SYNC_RETRIES`, `KURA_DISK_BYTES`)
- Modify: `xtask/src/main.rs` (`boot_files` and `run`)
- Modify: `crates/sumi-kurafs-serve` exports, read by xtask; add the dependency to `xtask/Cargo.toml`

**Interfaces:**
- Consumes: `SYS_VERSION_FRAMES` and `SYS_VERSIONS_MAX` from `sumi_kurafs_serve::versions`.
- Produces:
  - `image::sys_files(programs, made, library) -> Result<Vec<SysFile>, String>`: the same list and pie checks the `sysimage` builder had, as files;
  - `Image::sys`;
  - `kura::sync_sys` and `kura::SyncReport`.

- [ ] **Step 1: Write the failing host tests** in `xtask/src/kura.rs` (on temp files):
  - `sync_writes_a_fresh_sys`: after `sync_sys` on a new pool, every `SysFile` reads back with its bytes and mode, owner 0/0. The volume is `VolumeKind::Sealed`. The report is `written = n, removed = 0, kept = 0`.
  - `sync_rewrites_only_changed_files`: a second sync with one file changed reports `written 1, kept n-1`, and that file's `data_gen` rose.
  - `sync_removes_files_gone_from_the_image`: a file left out is gone, and so is a directory that is left empty.
  - `sync_keeps_other_volumes`: a home file and `etc/passwd` survive a sync byte for byte.
  - `sync_on_a_stage3_pool` (Review Focus 3): on a pool made by stage 3's `make_image` (an empty `sys`, no `USR_DIRS`) holding a home file, `sync_sys` fills `sys`, makes `USR_DIRS`, and the home file is unchanged.
  - `sync_retries_when_full`: a pool where one sync's changes exceed the free space before a commit succeeds after commits, within `SYNC_RETRIES`.

  In `image.rs`:
  - `sys_fits_its_version_budget`: for the Normal, Login and Doom images, the sum of `ceil(len/4096)` over `sys` files is at most `SYS_VERSION_FRAMES`, and the file count is at most `SYS_VERSIONS_MAX`.
  - `only_images_with_sys_get_one`: Services, Consoles and Kura have `sys: None`.
- [ ] **Step 2: Run and see them fail.** `cargo test -p xtask --offline sync_ sys_fits only_images`. Expected: compile errors.
- [ ] **Step 3: Implement `sync_sys`.**
  - Open the pool; create `sys` (`Sealed`, root `0/0/0o755`) if it is missing.
  - Walk the image's files:
    - unchanged bytes and mode → kept;
    - otherwise create or rewrite them (`set_size` then `write`), with directories `0o755`.
  - Unlink every file and empty directory of `sys` that is not in the list.
  - Make `USR_DIRS`.
  - On `NoSpace`, commit and retry the step, up to `SYNC_RETRIES`.
  - Commit at the end.
  - `Data::SameAs` names (`lib/libc.so` with `lib/ld-musl-x86_64.so.1`, and `bin/tcc` with `bin/cc`) are written as two files (R92).
  - Modes: `bin/`, `services/` and `share/test/` 0755; everything else 0644.
- [ ] **Step 4: Wire it in.**
  - `boot_files` runs `sync_sys` on each boot's fresh disk when `image.sys` is `Some`.
  - `run` does build → `lock_run_disk` → `keep_run_disk` → `sync_sys` → QEMU, and prints the `run` line.
  - `kura-image` writes no `sys` (it makes a disk for another purpose; R92).
  - `KURA_DISK_BYTES` becomes 128 MiB.
- [ ] **Step 5: Run and see them pass.** Run `cargo test -p xtask --offline`. Then the full `cargo xtask test`: every boot still passes (`sysfsd` still serves `/sys`; the disk merely holds a copy).
- [ ] **Step 6: Commit.** `feat(xtask): write the sys volume into every disk and run/disk.img (R92)`.

### Task 7: `/sys` and `/bin` from Kura

**Files:**
- Modify: `user-std/kurafsd/src/open.rs` (`TREE_NODES` gains `sys` and `bin`; `bin` resolves to `sys`'s `bin`)
- Modify: `user/conf/services.conf`, `user/testconf/login.conf`: the `sysfsd` node leaves; `kurafsd`'s `publish` takes its final form
- Modify: `user-std/stdfs/src/main.rs` (`sys_slice` adapted, `bin_and_sys_bin_agree`)
- Modify: `xtask/src/main.rs` (the normal, login and fude scripts: `sysfsd serving` out, `kurafsd`'s `serving /sys /bin /usr /applications` in; the `sysfsd crashed` and `sysfsd ended` fail-ons near lines 2538 and 6864 become `kurafsd`'s)
- Modify: `docs/hierarchy.md` (`/sys` and `/bin`: `kurafsd`)

**Interfaces:**
- Consumes: Task 5's `GET_SLICE` and Task 6's `sys` volume.
- Produces: `/sys` and `/bin` served by `kurafsd` in the Normal, Login and Doom images.

- [ ] **Step 1: Adapt the `stdfs` test first.**
  - `sys_slice`: `GetSlice` on `IMAGE_FILE` still answers one handle, not writable and mappable executable. Asked 300 times, it answers each time and costs `kurafsd` no new version: the 300 answers are duplicates of one handle.
  - Still `UNSUPPORTED` on `/boot` and `/tmp`. On `/sys/etc`, a directory, also `UNSUPPORTED`.
  - New `bin_and_sys_bin_agree`: `stat` of `/bin/ls` and `/sys/bin/ls` give one `file_id` and one `service_id` (P8). A slice of each has the same size.
- [ ] **Step 2: Change `NORMAL_BOOT` first (step 4's script change) and run to see it fail.** `cargo xtask test --boots`. Expected: the normal boot fails waiting for `kurafsd` `serving /sys /bin /usr /applications`. `bin_and_sys_bin_agree` may already pass against `sysfsd`; it pins the behaviour across the switch, so say so in the report.
- [ ] **Step 3: Implement the switch.**
  - Add `sys` and `bin` to `TREE_NODES`.
  - Remove `sysfsd`'s node from the two configurations; `kurafsd`'s `publish` takes its final form.
  - `logind` and `privd` keep `/sys` and `/bin` as before.
  - `sumi-posix`'s `Road::Sys` (`through_sys`) is set by the path, below `/sys` or `/bin`, and needs no change. Confirm this by reading `calls.rs:1338` and say so in the report.
  - `kurafsd` logs `serving /sys /bin /usr /applications` once its tree is up.
- [ ] **Step 4: Update the scripts.**
  - `NORMAL_BOOT` and the login and fude scripts: drop the `sysfsd` `serving ` step and expect `kurafsd`'s line after `pool on blk0 at commit`.
  - Move the `sysfsd` fail-ons to `kurafsd`.
  - Measure each boot's time and compare it with the last run's.
- [ ] **Step 5: Run and see it pass.** The full `cargo xtask test`. `fude-libs`, `fude-sudo` and `login-sudo` pass unchanged: the run-time linker and `libc.so` come by `GetSlice` from Kura, and `sudo`'s lock 3 still passes code from `/sys`.
- [ ] **Step 6: Commit.** `feat(kurafsd): serve /sys and /bin from the sealed sys volume; sysfsd leaves the configurations`.

### Task 8: Two-stage configuration

**Files:**
- Modify: `crates/sumi-config/src/lib.rs` (`two_stage`, `SYS`, `BOOT_CONFIG`, `SYSTEM_CONFIG`; programs below `/boot` or, in stage 2, `/sys`), `crates/sumi-config/src/tests.rs`
- Create: `user/init/src/system.rs`
- Modify: `user/init/src/main.rs` (at most 20 lines: call `system::second_stage` after the first `children.start`, and route packets to the second `Children`)
- Modify: `user/supervisor/src/main.rs` (read the second file when its node is there)
- Modify: `user/sumi-rt/src/supervise.rs` (`program`: a path outside `/boot` by `GetSlice`)

**Interfaces:**
- Consumes: Task 7's `/sys` served by `kurafsd`.
- Produces:
  - `two_stage(first, second) -> Result<(Config, Config), ConfigError>`
  - `system::second_stage(ctx: &Ctx, first: &Config, first_text: &str, log: Handle) -> Option<Children>`
  - `Config::publishes(&self, path: &str) -> bool`

- [ ] **Step 1: Write the failing `sumi-config` tests.**
  - `two_stage_merges_and_checks`: stage 1 is `devd` and `kurafsd` (which publishes `/sys`); stage 2 is `accountd`, parent `init`, program `/sys/services/accountd`. The result is `Ok`, the first config holds two nodes and the second one.
  - `two_stage_refuses_a_name_twice`.
  - `two_stage_refuses_sys_program_in_stage_one`: a stage-1 program under `/sys` is `Err`.
  - `two_stage_refuses_stage_one_parent_of_stage_two`: a stage-2 node whose parent is a stage-1 supervisor is `Err`.
  - `two_stage_raw_disk_across_stages`: `raw_disk = yes` in stage 2 with `kurafsd` in stage 1 is `Err`.
- [ ] **Step 2: Run and see them fail.** `cargo test -p sumi-config --offline two_stage`. Expected: a compile error.
- [ ] **Step 3: Implement `two_stage`.**
  - Parse both texts and merge into one `Config` for `check("/")`.
  - Programs: stage-1 nodes below `BOOT`; stage-2 below `BOOT` or `SYS`.
  - A stage-2 node's parent is `init` or a stage-2 supervisor.
  - Return the two parts.
- [ ] **Step 4: Implement `supervise::program`.**
  - A path below `/boot` keeps today's way (`ctx.elf`, else `GetVmo` and `run_copied`).
  - Any other path: `ns::open` through `ctx.view`, `file::get_slice`. A `None` slice or `UNSUPPORTED` fails the start with `protocol("program")`.
  - The slice is the program, as std's `program_object` uses it.
- [ ] **Step 5: Implement `init`'s second stage** in `user/init/src/system.rs`.
  - If `first.publishes(SYS)`, open `SYSTEM_CONFIG` through `ctx.view`.
    - Retry `NOT_FOUND` and `UNAVAILABLE` every 50 ms through `ctx.wait`, so `/boot` stays served, up to `SYSTEM_WAIT_NS`.
    - Any other status ends the wait.
  - Read it (at most 64 KiB) and run `two_stage`.
  - Build `Children::new(second.children_of(ROOT), false, SYSTEM_CHILDREN_KEY)` and start it.
  - Log `second stage: {n} services from /sys/etc/services.conf`, or `no system on Kura ({status}); nothing more to start` and `None`. A config error logs `services.conf:{e}` as today, which `SERVICES_FAIL_ON` already catches.
  - In `main.rs`, route a packet to the second `Children` when `owns` says so.
- [ ] **Step 6: Implement `supervisor`.**
  - If its own node is not in stage 1, it reads `SYSTEM_CONFIG` too and uses `two_stage`'s merge to find its children.
  - A stage-2 supervisor's view must keep `/sys`. The consoles supervisor's `ns` gains `/sys` in Task 9's files.
- [ ] **Step 7: Run and see them pass.** Host tests and clippy for `sumi-config`; `cargo xtask build` compiles `init`, `supervisor` and `sumi-rt`. The boot proof is Task 9's: until the configuration splits, every boot is single-stage and `cargo xtask test` must pass unchanged. Run it.
- [ ] **Step 8: Commit.** `feat(init,supervisor): a second configuration from the sealed /sys (R93, R100)`.

### Task 9: The boot module shrinks to the early set

**Files:**
- Create: `user/conf/services-system.conf`, `user/testconf/login-system.conf`
- Modify: `user/conf/services.conf`, `user/testconf/login.conf` (stage 1 only)
- Modify: `xtask/src/user.rs` (`PROGRAMS`: `accountd`, `ramfsd`, `logind` and `privd` become `Where::Sys`, `services/NAME`, `In::Sessions`; test `no_session_program_in_the_ramdisk`'s list)
- Modify: `xtask/src/image.rs` (`CONFIG_FILES` and the swap tables: the system configuration into `sys` at `etc/services.conf` for Normal, Doom and Login)
- Modify: `user-std/logind/src/session.rs` (`SELF_PATH = "/sys/services/logind"`; `elf_of` by `GetSlice`)
- Modify: `user-std/logind/tests/budget.rs`, `user-std/consoled/tests/fits.rs` (read both stages)
- Modify: `crates/sumi-config/src/tests.rs` (`shipped_two_stages_check`)
- Modify: `docs/hierarchy.md` (`/sys/services`: service programs, not on `PATH`), `docs/invariants.md` V5's numbers (re-measured here; Task 13 rewrites the prose)

**Interfaces:**
- Consumes: Task 8's two stages; Task 6's `sys_files`.
- Produces: the shipped boot module, which holds `init`, `nsd`, `supervisor`, `devd`, `i8042`, `rtc`, `virtio-blk`, `dispd`, `consoled` and `kurafsd`, plus the test images' own test programs, and in `/boot/etc` `services.conf` (stage 1), `drivers.conf`, `console.conf`, `policy.conf`, the accounts seed, and `/boot/share/skel`.

- [ ] **Step 1: Write the failing tests.**
  - `xtask/src/user.rs`:
    - `boot_module_is_the_early_set`: the Normal ramdisk's `bin/` is exactly the ten programs above;
    - `services_live_in_sys`: the Normal image's `sys` holds `services/accountd`, `services/ramfsd`, `services/logind` and `services/privd`, mode 0755.
  - `shipped_two_stages_check` in `crates/sumi-config/src/tests.rs`: `two_stage` of `user/conf/services.conf` and `user/conf/services-system.conf`, and of the login pair, is `Ok`; add both new files to the `include_str!` lists (RED: they do not exist yet, a compile error).
- [ ] **Step 2: Run and see them fail.** `cargo test -p xtask --offline boot_module_is services_live` and `cargo test -p sumi-config --offline shipped_two_stages`.
- [ ] **Step 3: Split the configurations.**
  - Move the stage-2 node blocks whole to the new files, with programs at `/sys/services/NAME`. `consoled` stays `/boot/bin/consoled`.
  - The `consoles` supervisor's `ns` gains `/sys` (it reads its configuration there); `console1`–`console5` keep theirs.
  - `services.conf`, `consoles.conf` (test) and `kura.conf` stay single-stage: they publish no `/sys`.
- [ ] **Step 4: Move the programs and fix `logind`'s self-start.** `logind` starts its helpers from `SELF_PATH` by `GetSlice` (as Task 8's `program` does).
- [ ] **Step 5: Run and see them pass.**
  - Host tests for xtask, `sumi-config`, `logind` and `consoled`.
  - The full `cargo xtask test`: the normal boot shows `second stage: 5 services from /sys/etc/services.conf` (stage 2's children of `init`: `accountd`, `ramfsd`, `logind`, `privd`, `consoles`; add this step to `NORMAL_BOOT` after `kurafsd`'s `serving` line, and the login scripts' equivalent with their own count).
  - Read the login boot's frames line, and update V5's numbers and the host test that compares `ROOT_FRAMES` with the login floor if it moved.
- [ ] **Step 6: Commit.** `feat(image): the boot module holds the early set; services start from /sys (R94)`.

### Task 10: The system image, `sysfsd` and the second module retire

**Files:**
- Delete: `crates/sumi-sysimg/` (and its workspace entries), `user/sysfsd/` (or wherever `sysfsd` lives; its `PROGRAMS` entry)
- Modify: `xtask/src/image.rs` (`SYSIMG`, `sysimage`, `limine_conf` lists one module, `assemble`, `Image`; tests `both_modules_are_whole_pages` → `the_module_is_whole_pages`, `every_build_has_an_image` → `every_build_with_sys_has_one`)
- Modify: `kernel/src/user/mod.rs` (`sysimage_module`, `sysimage`, `init_bootstrap`'s names), `kernel/src/main.rs:107-121` (the log line), `kernel/src/user/tests/{freeze.rs,slices.rs,modules.rs}`
- Modify: `crates/sumi-abi` (`SYSIMAGE_RIGHTS` and its tests go), `crates/sumi-config` (`Grant::SystemImage` goes), `user/sumi-rt/src/supervise.rs` (`Ctx::system_image` and the grants table row), `user/init/src/main.rs` (`log_system_image`, `boot.take("sysimage")`: lines removed only), `crates/sumi-bootfs` (`Slices` and `from_files`, if nothing else uses them)
- Modify: `xtask/src/main.rs` (`NORMAL_BOOT`'s `init` ` entries` step goes; `SERVICES_FAIL_ON` loses the two `system image: unusable` lines)

**Interfaces:**
- Consumes: Tasks 7–9 (nothing reads the system image any more).
- Produces: one Limine module. The kernel line is `boot modules in place: ramdisk {} pages, paid by no job ({} used)`.

- [ ] **Step 1: Write the failing tests.**
  - `limine_conf_has_one_module` in `image.rs`.
  - `system_image_grant_unknown` in `sumi-config`: `grants = system_image` is `Err`.
  - The ktests that used `sysimage()` use the ramdisk module's object with `VMO_FROZEN_RIGHTS`, and their assertions keep what still applies: freeze, slice and exec rights. `sysimage_handle_rights` is deleted with its constant.
- [ ] **Step 2: Run and see them fail.** `cargo test -p xtask --offline limine_conf` and `cargo test -p sumi-config --offline system_image_grant`.
- [ ] **Step 3: Delete and adapt,** as listed. Grep afterwards: `grep -rn 'sysimg\|sysimage\|SYSIMAGE\|sysfsd\|system_image' --include=*.rs --include=*.conf --include=*.toml .` lists nothing outside `docs/` and `target/`.
- [ ] **Step 4: Run and see them pass.** All host tests touched, plus `cargo xtask test` (ktests included).
- [ ] **Step 5: Commit.** `refactor: retire the system image, sysfsd and the second boot module (R95)`.

### Task 11: A boot with no pool stops with a message

**Files:**
- Modify: `user-std/kurafsd/src/main.rs` (`MemDisk`, `RAM_POOL_BYTES` and the RAM path go), `user-std/kurafsd/src/decide.rs` (`falls_back` → `no_pool(why: NoPool) -> bool`, the same classes), `user-std/kurafsd/src/mem.rs` (delete if only `MemDisk` lived there)
- Modify: `user-std/kurafsd/src/conn.rs` (in the no-pool state every request answers `IO`)
- Modify: `user-std/dispd/src/state.rs` (`State::new`: `LOG_SCREEN` in front; `attach` of screen 1 brings it forward unless the user switched)
- Modify: `xtask/src/main.rs` (`NORMAL_NOPOOL_BOOT`, `NORMAL_NOPOOL_FAIL_ON`, `NORMAL_BOOT_FAIL_ON` gains `("kurafsd", "no Kura pool on blk0")`, T10-m1)

**Interfaces:**
- Consumes: Task 8's `init` wait, which ends on `IO`.
- Produces: `kurafsd`'s no-pool line and state.

- [ ] **Step 1: Write the failing host tests.**
  - `decide.rs`: `no_pool_classes`, with the same table as today's `falls_back` test (renamed).
  - `dispd` `log_screen_until_console_one` (Review Focus 5):
    - `State::new` has `LOG_SCREEN` in front;
    - attaching screen 1 brings 1 in front;
    - a user's switch to 3 before screen 1 attaches leaves 3 in front after the attach;
    - with nothing attached, a switch to 2 shows 2 and back to 12 shows 12.
- [ ] **Step 2: Run and see them fail.** Run the `user-std` host tests for `kurafsd` and `dispd`.
- [ ] **Step 3: Implement.**
  - `kurafsd`: on a `no_pool` class, log the line, stay up, and answer every request on every node with `IO`. Mounts stay bound, so nothing hangs.
  - R73's error class (an error reading an existing pool) still exits 5 and is restarted.
  - `init`: Task 8's wait ends on `IO` and logs `no system on Kura (-105); nothing more to start`.
  - `dispd`: as tested.
- [ ] **Step 4: Rewrite `NORMAL_NOPOOL_BOOT`.**
  - Expect `nsd` `namespace up`, `BLK_BOUND`, `BLK_UP`, then `kurafsd` `no Kura pool on blk0 (` and `init` `no system on Kura (`, then `logscreen` `attached 12`, then a 5 s quiet window.
  - It fails on `console1` `attached 1`, on `kurafsd` `pool on blk0 at commit`, on `stopping`, and on `NORMAL_BOOT_FAIL_ON` minus the new no-pool line.
- [ ] **Step 5: Run and see them pass.** The host tests, then the full `cargo xtask test`. In the normal boot, `logscreen` `attached 12` may now come before `console1` `attached 1`. These are `Seen` steps, which do not depend on order; confirm it.
- [ ] **Step 6: Commit.** `feat(kurafsd,dispd): no pool, no system: the log screen says so (R96, R97)`.

### Task 12: The library order, `PATH`, and `sudo` loading only from `/sys/lib`

**Files:**
- Modify: `xtask/src/image.rs` (`LINKER_PATH_FILE`)
- Modify: `user-std/logind/src/dialogue.rs:108`, `user-std/privd/src/lib.rs:864` (`PATH`)
- Modify: `xtask/src/main.rs` (new boot script `FUDE_USR`, in the Login image, registered with the other fude boots)
- Modify: `docs/hierarchy.md` (the search order, and `PATH` from proposal to fact)

**Interfaces:**
- Consumes: Task 5's `/usr` directories; `libgreet.so`, `lib/second/libgreet.so`, `libshout.so` and `cgreet` (Login image).
- Produces: the order `/sys/lib`, `/usr/local/lib`, `/usr/lib`, and `PATH=/bin:/usr/local/bin:/usr/bin`.

- [ ] **Step 1: Write the failing boot script `FUDE_USR`.** It runs as the admin test user, as `login-sudo` does, and has five steps:
  - **u1:** `sudo cp /sys/lib/libshout.so /usr/lib/libloud.so`, then `LD_PRELOAD=libloud.so cgreet`. Expect the line `cgreet` prints with `libshout`'s name (the one `fude-libs` expects for `LD_PRELOAD`): a library found in `/usr/lib`.
  - **u2:** `sudo cp /sys/lib/second/libgreet.so /usr/lib/libgreet.so`, then `cgreet`. Expect `libgreet`'s first build's line, not `second`'s: `/sys/lib` wins.
  - **u3:** `sudo cp /sys/bin/cgreet /usr/bin/cgreet2`, then `cgreet2`. Expect the u2 line: found by `PATH`.
  - **u4:** `sudo cgreet2`. Expect `privd`'s refusal for a program outside `/bin`, `/sys` and `/boot` (the line its `program_path` refusal prints today).
  - **u5:** `echo $PATH`. Expect `/bin:/usr/local/bin:/usr/bin`.
- [ ] **Step 2: Run and see it fail.** `cargo xtask test --boots` with `fude-usr`. Expected: u1 fails (`libloud.so` not found; the path file names `/sys/lib` alone).
- [ ] **Step 3: Implement.** Change `LINKER_PATH_FILE` and the two `PATH` values. `privd`'s `program_path` and `sumi-posix`'s lock 3 stay as they are. Under `sudo`, musl ignores `LD_*` (`AT_SECURE`), and lock 3 maps code only through `sys`, so a library in `/usr/lib` cannot load into a marked program. `fude-sudo`'s existing refusal step is that proof; name it in the report.
- [ ] **Step 4: Run and see it pass.** The full `cargo xtask test`.
- [ ] **Step 5: Commit.** `feat: /usr/local/lib and /usr/lib after /sys/lib; PATH gains /usr/local/bin and /usr/bin (R98)`.

### Task 13: Docs, rulings, and the stage close

**Files:**
- Modify: `docs/invariants.md`, `docs/hierarchy.md`, `docs/superpowers/specs/2026-12-11-sumi-phase10-kurafs-design.md` (§23), `docs/superpowers/plans/2026-12-14-sumi-phase10-followups.md`, this plan ("Rulings made during the build", "Minors left")

- [x] **Step 1: Update `docs/invariants.md`.** Each entry stays self-contained, with *Where* and *Checked by* naming functions and tests.
  - **New K5:** "In a normal boot nothing changes `sys`. `kurafsd` refuses every change in a sealed volume (`Fs::sealed`), only xtask on the Mac writes it (`kura::sync_sys`, QEMU stopped), and the update node is phase 10b." Checked by the Task 2 tests.
  - **New K10:** "Only `kurafsd`'s view keeps `/dev/blk0`. `sumi-config` refuses `/`, `/dev` or the raw disk in any other view of a configuration that has `kurafsd`, and `raw_disk = yes` only where there is none." Checked by the Task 1 tests.
  - **New K11:** frozen versions. One per `(volume, object, data_gen)`; charged to `kurafsd`'s two quotas, with the bound and the two lives; the fallback to the asker's copy; `GET_SLICE` on `sys` only.
  - **Amend:**
    - F1, F2, P11, N11, B2, B3, B14, B15, B16, M12, J13, A8 and A1: `/sys` is `kurafsd`'s, there is no second module, and slices are version duplicates.
    - P8: same-named files of `SameAs` have distinct ids.
    - K6, K9, K-C1: the `/dev`-whole holders are gone.
    - V5: Task 9's numbers.
    - M15 and P11: `kurafsd` freezes versions.
  - Update the "As of" line.
- [x] **Step 2: Update `docs/hierarchy.md`.** Check the rows the tasks added (`/dev/blk0`, `/usr/*`, `/applications`, `/sys/services`, the search order, `PATH`); `/boot`'s contents are now the early set.
- [x] **Step 3: Spec §23.**
  - Amend entry 4 (the inode's `data_gen` at bytes 57..65), 19 (the RAM fallback retired, R96), 26 (`kurafsd` now freezes versions too) and 32 (R81 settled: R83–R85).
  - Add new entries for R87, R88, R89, R93 and R94.
- [x] **Step 4: Follow-ups.**
  - Close the Stage 4 items Task 1 assigned.
  - Add a `## Stage 4: built` list and carry what is left to Stage 5 or 6:
    - the rescue set;
    - `kura` in the boot module;
    - the READ page cache (R90);
    - `SameAs` as links or `CLONE` (R92);
    - the accounts seed and hashes still in the ESP.
- [x] **Step 5: Stage close.** After the final review's fix wave, run `cargo xtask test` three times on the final tree and record the three results here.
- [x] **Step 6: Commit.** `docs: phase 10 stage 4 — the system on Kura (invariants, hierarchy, spec §23, follow-ups)`.

---

## Rulings this plan makes (R83–R101)

- **R83:** The `/dev` keeps are narrowed to what each service opens: `dispd` keeps `kbd0`, `mouse0` and `rtc0`; `kurafsd` keeps `blk0` and `rtc0`; `ramfsd`, `logind` and `privd` keep `rtc0`. — The owner's decision on R81, and each list was read from the code (`program.rs` 760/768, `devices.rs:136`, `blk.rs:366`, std's `time.rs`, `session_view::KEEP`). — If a service later opens another device, it gets `NOT_FOUND` at that open, which its boot shows at once.
- **R84:** Before deriving a child's view, `supervise` waits up to `KEEP_WAIT_NS` (5 s) for every kept path to be listed in its parent's directory. It never opens the node, and it waits through `ctx.wait` so that `init` keeps serving `/boot`. — `devd` binds device nodes asynchronously, and a keep of an unbound path is `NOT_FOUND` (H2). Opening `kbd0` would steal its one reader. Waiting without serving `/boot` deadlocks `devd`'s driver loads. — A machine without a mouse fails `dispd`'s start after 5 s and on every restart. On QEMU there is always one; real hardware (the Pi) will need optional keeps.
- **R85:** `sumi-config` refuses a keep of `/`, `/dev`, or `/dev/blk0` and below, for every node but `kurafsd` (`/dev/blk0` exactly). `raw_disk = yes` lifts this only in a configuration without `kurafsd`: the services boot's `tests`, `devdemo` and `selftest`. Bind scopes need no rule: `nsd` resolves a scope holder's opens in its view (`scope_holder_opens_only_in_its_view`). — The owner's decision on R81, and test boots without a pool still need the disk. — If a future configuration needs `kurafsd` and a raw-disk tool together, it must wait for the rescue design (stage 6).
- **R86:** A sealed volume answers `ACCESS_DENIED` to `open` for any change (before the lookup, as `sysfsd` did), and to `mkdir`, `unlink`, `rename` within it, `set_mode`, `set_mtime`, `write` and `set_size`. A rename across volumes stays `CROSS_DEVICE`. The library itself does not refuse. — K5 must hold before `/sys` is served, and xtask writes through the library. — A library user other than xtask could write `sys`. Today there is none on Sumi.
- **R87:** A version is `(volume, object, data_gen)`, with `data_gen` a `u64` in the inode's reserved bytes 57..65, raised by every `write` and `set_size`. It is not the spec's "data root pointer": the library has none (extents are items in the volume tree). The format version stays: old inodes read 0, and xtask makes test pools fresh. — It is exact and cheap, as §7.3 asks. — A future data-changing call that forgets to raise it would serve stale code to new starts. The `write` and `set_size` tests pin the two that exist; stage 5's `CLONE` must keep the value or raise it.
- **R88:** Shared versions are charged to `kurafsd`, not to the asker, through two quotas on its own job: `sys` 8192 frames (never evicted), and other volumes 2048 frames (LRU, 256 entries). The bound is a const assertion that counts connections, both budgets twice (a restarted `kurafsd`'s predecessor's versions stay charged while mapped) and pool working memory against `frames:32768`. When a budget refuses, `GET_SNAPSHOT` falls back to today's asker-paid copy and `GET_SLICE` answers `UNSUPPORTED`. — Sharing is the point of §7.3, and charging once is the only way two starts can share. The kernel enforces each quota. — After a second restart within one boot, with programs still mapping two generations of `sys`, `GET_SLICE` can refuse and dynamic C programs fail to start (the run-time linker is fetched by `GET_SLICE` alone) until those programs end.
- **R89:** `GET_SLICE` answers on `sys` only, for any file the asker may read (no x bit, as `sysfsd`: N11), with a duplicate of the version (`VMO_SLICE_RIGHTS`). `GET_SNAPSHOT` answers the shared version on every volume under F1's x rule. `GET_VMO` stays `UNSUPPORTED`. — This is §7.2's text. A version spans exactly the file, so a slice of all of it is the version itself. — If a client relied on two slices being distinct objects, it would see them alias. None does.
- **R90:** Stage 4 builds no page cache for `READ`; §7.3's cache is the version cache. — Nothing in stage 4 is read-bound, and a data cache needs the memory rule of §6.3. — Reads stay at pool speed (one B-tree walk per extent) until the desktop asks for more.
- **R91:** `kurafsd` publishes `sys:/sys`, `bin:/bin` (`sys`'s `bin`, so the ids agree with `/sys/bin`), `usr:/usr` and `applications:/applications`. `usr` and `applications` are `0/0/0o755` roots, written through `sudo` by F1 alone. `USR_DIRS` are made by xtask. — These are §5.1's volumes and owners, with no uid gate. — An admin's `/applications` write needs `sudo` until stage 5's per-volume grants.
- **R92:** `kura::sync_sys` rewrites only changed files, removes what left the image, retries `NoSpace` after a commit up to 8 times, and writes each `SameAs` name as its own file. `kura-image` writes no `sys`. Disks are 128 MiB. — A diff keeps `run/disk.img`'s other volumes and K4's freeing margin, and there are no links or `CLONE` yet. — `libc.so` is stored twice (about 1 MiB), and P8's same-file ids differ for those pairs.
- **R93:** Two stages. Stage 1 is `/boot/etc/services.conf`, with programs below `/boot`. Stage 2 is `/sys/etc/services.conf`, with programs below `/boot` or `/sys`, and parents that are `init` or stage-2 supervisors. Both are checked as one configuration. `init` reads stage 2 only when stage 1 publishes `/sys`; it waits up to 30 s while serving `/boot`, stops on any status but `NOT_FOUND`/`UNAVAILABLE`, and runs stage 2 as a second `Children`. — This is §8.3's two-stage configuration, and one check over the whole keeps every rule (raw disk, code authority, storage) global. — A stage-2 node that should restart a stage-1 sibling cannot: escalation stays within its own stage.
- **R94:** The boot module holds `init`, `nsd`, `supervisor`, `devd`, `i8042`, `rtc`, `virtio-blk`, `dispd`, `consoled` and `kurafsd`. `accountd`, `ramfsd`, `logind` and `privd` move to `/sys/services`, which is not on `PATH`. `/boot/etc` keeps `drivers.conf`, `console.conf`, `policy.conf` and the accounts seed; `/boot/share/skel` stays. The rescue login, Fude and `kura` join in stage 6 and stage 5. — This is §8.3's list minus rescue (owner's decision 3). Service programs are not commands. — If stage 6 needs any moved service in rescue, it comes back into the boot module then.
- **R95:** SYSIMG, `sumi-sysimg`, `sysfsd`, `Grant::SystemImage`, `SYSIMAGE_RIGHTS` and the second Limine module are deleted. The ktests freeze and slice the ramdisk module instead. — The owner's decision 2: `/sys` comes only from Kura. — The frozen-module ktests lose their second module. The ramdisk exercises the same paths.
- **R96:** R64's RAM fallback is retired. A disk with no pool makes `kurafsd` log `no Kura pool on blk0 ({why}); nothing to log in to until the rescue console`, stay up, and answer `IO` to every request. `init` then starts no second stage. R73's error class (an unreadable existing pool) still exits and restarts. — The owner's decision 2. Answering keeps every mount from hanging, and `IO` ends `init`'s wait at once. — A transient `blk0` failure at boot leaves the system at the log screen until reboot.
- **R97:** `dispd` starts with the log screen (12) in front and brings screen 1 forward when it attaches, unless the user switched first. — The pool-less message must be on the screen with no key pressed. — Every boot now shows the log for a moment before the login prompt. If the owner dislikes it, the rule can apply only when `init` logs the no-system line.
- **R98:** The linker's path file is `/sys/lib`, `/usr/local/lib`, `/usr/lib`, and `PATH` is `/bin:/usr/local/bin:/usr/bin`. `privd`'s `program_path` (below `/bin`, `/sys`, `/boot`) and lock 3 are unchanged, so `sudo` neither starts nor maps code from `/usr`. — This is §9's order. — A user who installs a library of the same name in `/usr/lib` gets the system's: intended.
- **R99:** In `sys`, files below `bin/`, `services/` and `share/test/` are 0755 and everything else 0644; directories are 0755; the owner is 0/0. — These are the system image's modes, plus the new directory. — A library needs no x bit, since `GET_SLICE` on `sys` ignores it (R89).
- **R100:** `init`'s change lives in `user/init/src/system.rs`, and `main.rs` changes by at most 20 lines. — The `sudo shutdown` session (`claude/shutdown-5ed232`) edits `main.rs` too. — A conflict at merge is a rebase of a few lines.
- **R101:** The follow-ups' Stage 4 items are assigned as in Task 1's step 1. Snapshot-related items move to stage 5. — Owner's decision 3. — None of them is reachable before snapshots exist.

## Rulings made during the build

### Integration record · 15 December 2026

The task checklists above describe the original build sequence. This
record gives the actual results on `codex/kura-desktop-integration`.
The Phase 9 base is `00e16e0f`. Further work and review stay on the
integration line, separate from `main`.

| Work | Evidence |
|---|---|
| Tasks 1–10 | Imported the 15 commits through `38d6bdbe` in `11bd3c5b`. Both service stages are validated together for console and graphical boots. |
| Task 11 | `a6807b6e` includes the 16-file staged and unstaged handoff. The first combined full run passed in 697.7 s with four jobs and no configured game. Subsequent runs check the additional graphical missing-pool case. |
| Task 12 | `839d93e0` adds `fude-usr`. Its first library lookup failed before the change. The full suite then passed in 1,022.7 s with three jobs, including console Doom. |
| Local startup (`b788d0a7`) | `cargo xtask run` starts graphical login. A separate disk completed graphical → console → graphical startup, then `kura-check` reported zero leaked or multiply used blocks. |
| Task 13 | See the final runs below, the [ledger](../../invariants.md), [hierarchy](../../hierarchy.md), [design §23](../specs/2026-12-11-sumi-phase10-kurafs-design.md) and [follow-ups](2026-12-14-sumi-phase10-followups.md). |

- **B5, version budget** (`7458a769`). Count executable files and shared
  libraries for the build check. Data such as a WAD can use ordinary reads
  when the version budget refuses a slice. Test pools are 128 MiB. The
  persistent disk is 256 MiB.
- **B6, progress while waiting** (`9c799752`). Use `Ctx::wait` for opening
  and reading stage two and for fetching service programs. This lets
  `init` serve `/boot` during a storage restart. A failed read of an open
  configuration is a configuration error.
- **R93–R95, desktop.** The graphical boot module also carries `windowd`,
  `appd`, the shell and the pinned Suzuri bundle. The second stage starts
  login from `/sys/services`. A mounted `/applications` does not yet grant
  installation authority. Both session types retain narrow device views.
- **R96–R97, missing pool.** The actual diagnostic is
  `no system on Kura (IO)`. Stay on the log, cancel the graphical splash
  and suppress pending desktop startup. Screen 1 takes over only on a
  healthy console boot without an earlier selection. An unreadable
  existing pool still follows the separate exit-5 recovery path.
- **R98, search.** The copied test executable requires `sudo chmod +x`.
  Bare `sudo cgreet2` searches only `/bin`, reports the missing file and
  returns `UNAVAILABLE`. An explicit `sudo /usr/bin/cgreet2` is refused
  with `BAD_MESSAGE`. Both return status 3. The `fude-sudo` s8 and s9
  cases retain the marked versus unmarked loader check.
- **Development disk.** The owner requested graphical startup and Doom
  on the review branch. Keep `run/disk.img` per checkout so a build here
  cannot sync `sys` onto another checkout's disk. Both local profiles
  share this worktree's disk. Test accounts and temporary disks remain
  separate. The [desktop guide](../../desktop.md) covers the menu and WAD.

### Final verification

Three consecutive `cargo xtask test --jobs 4` runs passed on the code
at `b788d0a7`. The builds used an isolated directory and disposable
guest disks. All 4,972 tracked files outside `docs/` matched the worktree
byte for byte. The only configured local game inputs were the pinned
engine checkout and the owner's WAD. Test sessions used fixture accounts.

| Run | Host tests passed | Main kernel suite passed | Boot checks | Total |
|---|---:|---:|---:|---:|
| 1 | 2,125 | 453 | 578.1 s | 735.6 s |
| 2 | 2,125 | 453 | 574.7 s | 669.8 s |
| 3 | 2,125 | 453 | 579.0 s | 683.4 s |

Each run included both missing-pool paths, `fude-usr`, `fude-sudo`,
persistent login, Kura remount, both desktop resolutions and fault
recovery. Console Doom produced a 240-colour title screen. Desktop
Doom reached frame 70 from the menu, showed 184 colours in the sampled
title region, quit, allowed a fresh terminal and left an empty session
job on logout.

All seven Kura tests excluded from the standard command passed separately
in 2,155.72 s with `cargo test --locked --offline --release -p sumi-kurafs
-- --ignored --test-threads=1`. These covered the deep tree, power cuts
during writes and keep shortening, data against a model, 50,000 damaged
or random disk images, 2,000 randomized operation sequences with power
cuts, and space pressure during commit.

## Minors left

- The Stage 4 [follow-ups](2026-12-14-sumi-phase10-followups.md) track
  the rescue set, `kura`, data caching, duplicate files, recovery and
  account seeds on the ESP. The R88 limit for live generations remains.
- Desktop installation, recovery under storage failure and product
  release checks remain in the [release review](../../desktop-release.md).
  The graphical default on this branch is a development decision.
