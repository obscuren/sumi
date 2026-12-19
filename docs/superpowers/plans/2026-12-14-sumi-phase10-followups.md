# Sumi phase 10 (Kura): open follow-ups by stage

Written at the close of stage 3 (`kurafsd`: homes, settings and accounts on a Kura disk), 2026-12-14. Stages 1 and 2 left their open items in their plans' "Minors left" (docs/superpowers/plans/2026-12-12-sumi-phase10-stage1-kurafs-library.md and docs/superpowers/plans/2026-12-13-sumi-phase10-stage2-kura-disk.md). Stage 3's are here and in "Minors left" of docs/superpowers/plans/2026-12-13-sumi-phase10-stage3-kurafsd.md, which holds the per-task minors (T1-m1 and on) with their file and line.

**When planning a stage of phase 10, add its section here to the plan's pre-flight scan.**

## Stage 3: what it built

- `kurafsd` serves `/home` (one Kura volume per home), `/etc` and `/var` from the pool on `blk0`, with F1 through `sumi_ramfs::check_mode`; `ramfsd` serves `/tmp` only. The Stage 3 RAM fallback (R49, R64, R73) ended with R96.
- `storage = own` and `/var/private/NAME` (K9); `accountd`'s record in `service/accountd`, the `/etc` copies, the retired set kept (A1, R57, R75 to R77).
- The create-with-mode, `u64`-cursor and `CROSS_DEVICE` protocol change; the write flag on `virtio-blk`; `keep_reserve`; `OPENS_PER_APP` 256.
- Every boot has a Kura disk; `cargo xtask run` keeps `run/disk.img` (256 MiB, in the checkout that runs it).

## Stage 3: original migration notes

- **The first `cargo xtask run` in a checkout creates and seeds `run/disk.img`** (R61, amended in Stage 4 and Stage 5 A). A disk without a partition table or Kura partition is moved to `run/disk.img.old` unless that backup already exists. Once a Kura partition is recognised, missing labels, an unsupported revision or any other open failure stop startup with the disk in place.
- **After the first `cargo xtask run`, two inputs on the Mac no longer reach the running system** (C5, C7): edits to `conf/accounts.local` (the accounts live in `accountd`'s storage on `run/disk.img`; the file seeds only a new disk) and to the image's `console.conf` timezone (`/etc/console.conf` on the disk wins over `/boot/etc/console.conf`). Change them on Sumi (`useradd`, `passwd`, `sudo` over `/etc/console.conf`), or start a new disk.
- **`/home` lost `ramfsd`'s per-user quarter** (F2) until stage 5's system reserve: one user can fill the pool, after which `useradd` and `passwd` answer `IO` (`accountd`'s save fails) and the `/etc` copies fail to be written.
- The former raw-disk and RAM fallback gaps were closed in Stage 4.
- The owner's hashes are in `target/sumi/kura.img` as they are in the ESP (R78).
- **The shipped image holds no test or example program** (owner, 2026-12-14): `echo`, `devdemo` and `cores` run in the services boot, and `chello` is the login boot's only. That reverses phase 7.7's ruling 77-final-I1 (a ready-built dynamic `chello` in the shipped image); the shipped image keeps `libc.so`, the headers and `cc`, and the fude-libs boot still proves the dynamic link.

## Stage 4: built

- Only `kurafsd` keeps the raw disk in a system configuration (R81, K10).
  Sealed volumes reject mutations through the service (T6-m1, K5).
- The host syncs `sys` before boot. One module starts the early set. The
  second-stage account, login, privilege and RAM filesystem services live
  on Kura. Graphical boots retain the display and application servers
  and the pinned Suzuri bundle in the boot module. `/usr` and `/applications`
  are mounted. `GET_SLICE` and `GET_SNAPSHOT` share frozen versions (K11).
- An absent pool leaves the log visible and prevents login. Normal startup
  fails its boot check if that message appears (T10-m1). R96 replaces R64.
- The Codex integration checkout keeps its own `run/disk.img`. A rebuild
  refreshes `sys` on it: `cargo xtask run` (x86 and interactive ARM)
  takes the disk lock and, if the disk is safe, brings its sealed `sys` up
  to the build before QEMU starts (owner ruling Q1, 2026-12-19; 6J-1). It
  never makes or replays anything, writes no other volume, and attaches an
  unsafe disk as found, and attaches no disk if there is none. Not yet run in a guest: no `cargo xtask run` or ARM boot of a refreshed disk has happened. Host tests only: `attach_tests` (1), `refresh_tests` (11, including the full disk, new alias, read-only-only, not-sealed and Degraded cases), `purge_tests` (1, a genuinely resumable purge) and two ARM tests (`disk_use`, `attach_existing`). Later items for this code: move the refresh into `kura/refresh.rs`, give `Scope` methods instead of branches, and handle a missing disk in one place (it is handled in `refresh_sys` and in `refresh_run_disk`). Accounts,
  settings and homes persist across runs. Local
  account configuration seeds a new disk only. Test pools are 128 MiB.
  The persistent disk is 256 MiB. On a separate test disk, graphical,
  console and graphical boots followed by `kura-check` passed (R61).

## Stage 5 progress and release gates

See the [Stage 5 plan and results](2026-12-15-sumi-kura-stage5-plan.md)
and [operator guide](../../kura.md). Snapshots exclude service volumes.
Home accounting, owner checks, limits, system reserve, `storage = own SIZE`,
staged `CLONE`, versions, `kura` and resumable range release are implemented.
The private control service publishes bounded events and owner notices.
`/admin/homes` is separate. A watch consumer must reacquire authority and
rescan after a service restart. Both the Kura boot and the model exercise
client death during a staged copy.

- Preserve the exact cut memberships, quarantine, approval and replay
  checks in the [K review](../specs/2026-12-15-sumi-kura-purge-recovery.md).
  Neither repair nor rescue may circumvent an active maintenance fence.
- Follow the [Stage 5 M design](../specs/2026-12-15-sumi-kura-stage5-m-restore-design.md)
  for `kura restore PATH`. Reuse `sumi-recovery` in Files. The
  [qualification record](2026-12-15-sumi-kura-stage5-m-restore-plan.md)
  covers the console and desktop tests. Review KuraFS before Stage 6.
  Keep the long fault and pressure suites opt-in.
- File `READ` has no general page cache. Executable versions keep their
  existing independent ceiling. Reuse checked tree nodes only within
  one metadata validation walk. Measure application reads before allocating
  another cache. Link protocol work belongs to the POSIX phase.

## Stage 6: integrity and recovery

- Implement `INTEGRITY`, scrub, repair, `kura status` and an independently
  bootable rescue set. Retire the copy of the account seed and hashes in
  the ESP when the recovery and installation path can provision storage directly.
- Start at [`Walk` and `Pool::check`](../../../crates/sumi-kurafs/src/check.rs),
  its [history checks](../../../crates/sumi-kurafs/src/check/history.rs) and
  the independent [physical oracle](../../../crates/sumi-kurafs/src/tests/pool.rs).
  Preserve both maintenance checks before selection. Check both copies
  and old maps. Keep an unreadable root or inconsistent owner list from
  authorising a repair, a wipe or a free. Retain the protected-set damage
  fixtures, blind-slot cases and the lost-acknowledgement negative control.
- Preserve the [event and notice schema](../specs/2026-12-15-sumi-kura-stage5-layout.md#retention-and-event-records).
  The diagnostic ring is bounded and delivery is private. A missing health
  record is insufficient evidence of integrity. Keep the `kura` boot
  command usable without a separate installed application.
- Q10, ruled by the owner on 2026-12-19: a read-only mount keeps its
  health findings in memory. Built in 6I-10: the mounting service opts in
  (`Pool::observe_read_only_mount`), views and forks never do, and nothing
  is queued or written. Left: the findings are lost at unmount (K-I1 gap,
  which follows from ruling (b)), and the guest evidence of row I07 with the
  `mount_read_only` test argument waits for guest runs. See the plan's 6I
  rulings.
- Future: configurable notification actions, like zed's zedlets (for
  example mailing an administrator, which likely needs networking). The
  6I alert ruling will deliver to the administrator at once; the health
  event source must stay hook-ready so an action can be added without a
  wire change.
- Respect the [maintenance state table](../specs/2026-12-15-sumi-kura-purge-recovery.md#interlock-and-sequence)
  even in an independent rescue boot. A single clear copy cannot reopen a
  pool with an unreadable or active twin. Preserve the stopped source.
- Share the console-session code of `rescued` and `logind` (the handover,
  the session job, putting it in front, the hang-up): 6J-6 duplicated it in
  `user-std/rescued`; one library for both, in 6J-7 or after.
- **Existing development pools must be recreated (6L-1).** Owner ruling
  Q10 of the 6J–6M questions (2026-12-19): the installation record is a
  pool feature bit (incompat bit 1), not a revision bump. Every pool made
  before 6L-1, including `run/disk.img` and `run/aarch64/disk.img`, is
  refused in every mode with `OpenError::PredatesInstallRecord`. `kurafsd`
  treats it as no pool; `cargo xtask` names the way out and leaves the
  file as it is. The owner recreates each one: move it to a safe place, then
  `cargo xtask kura-image` (`--arch aarch64 kura-image` for ARM) and copy
  the image to the disk's path (`kura-image` writes only under
  `target/sumi`; `run` never makes a disk).
  No tool upgrades, repairs or recreates such a pool on its own. Copy
  anything wanted off an old pool with a build from before 6L-1 first.

## Restart behaviour (R75)

- **A running service's storage dies with `kurafsd`** (T11-m2). After a `kurafsd` restart, a service's `/var/private/NAME` add and its `storage` handle stay dead until that service restarts. `accountd` exits on `PEER_CLOSED` and `restart = always` brings it back (R75); `init` does not track `kurafsd`'s restarts. The next service with storage needs the same rule, or `init` should re-derive the add. `accountd`'s `max_restarts` can run out if `kurafsd` crash-loops.
- A restart of `kurafsd` fails every open file of every client (`PEER_CLOSED`); programs that hold files across a restart do not retry. `kurafstest` also checks stale directory and watch handles, followed by a fresh scan.
- The worst-case `init` stall per failed start is about 5 x `STORAGE_WAIT_NS` against a hung `kurafsd` (T11-m1).

## Paths no boot runs

- **`accountd`'s `(from /boot, no storage)` start and its R75 exit** run in no boot (T12-m3). The first is the configuration without `kurafsd`; the second needs `kurafsd` killed while `accountd` runs.
- **`accountd`'s late-save exit** (R76) and the unreadable-storage exit (R77) are covered by `store.rs`'s host tests only, not in a boot.
- **The wire-level rights gates of `kurafsd`'s connections** (`conn.rs`) have no host test (T8-m6).
- **A hung `blk0`** (a request with no reply for `BLK_REQUEST_NS`) is host-tested in `blk.rs`; no boot hangs the disk.
- **A damaged GPT** takes the error path (R73); no boot has a disk with a damaged GPT.

## Small things stage 3 left

- `/etc` copies are rewritten in place (T12-m2); a reader racing a rewrite can see a short file. C4 step 6 allows it, as `accountd` rewrites them at every start.
- `dispd`'s and `consoled`'s settings (keyboard, hostname, scrollback) still come from `/boot/etc/console.conf`, because they start before `kurafsd` (R60). Moving them needs a later start or a retry.
- `accountd` and `ramfsd` could use `keep_reserve` too. Only `kurafsd` (and the test `crashy`) do.
- `privd`'s `HOMES_NS` (60 s) was sized for `ramfsd`'s 43 000-node quarter; measure a removal of a Kura volume (T10-m3).
- `sumi-config` does not refuse a supervisor `bind` scope covering `STORAGE_NODE` or `/admin/homes` (T11-m6); no shipped configuration does it.
- `/var/log` and `/var/state` are `0755`, root's, readable in every session (T13-m2): review what a future writer puts there.
- The `storage` start handle carries `init`'s stamp (uid 0) (T11-m3): before services get their own uids it must carry the service's.
- Final-review candidates still open: T7-m1 (two more `NO_SPACE` after `rm` on a full disk, R71) and T12-m1 (`read_to_end` leaving hash bytes unzeroed). The final fix wave closed T3-m2 (`run/disk.img` renamed on any open error), T12-m7 (`undo()` missing in two `accountd` branches) and T14-m4 (p3 lost its exit-status check).

## Shutdown

The integrated stop path covers the authenticated desktop and both
service stages. Track these separately from the Stage 5 storage work.

- Give console jobs a save and exit protocol. Today `logind` closes their
  jobs on stop. Graphical applications already take part in voting.
- Design an authenticated greeter action and a policy for the power button.
- Check S5 and reset on physical machines. Firmware that needs `\_PTS`
  or a general AML interpreter is outside the present ACPI subset.
- Extend polite stop to selected service restarts. Keep crash recovery and
  explicit forced termination available independently.
- Exercise power loss during a failed final flush in the Stage 6 rescue
  matrix. A failed close must remain visible as an unclean shutdown.
