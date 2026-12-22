# Stage 6 · Recovery and failure states

**17 December 2026 · Design for implementation.** Q11–Q18 and Q25 govern the operator experience. Q2–Q5, Q8 and Q22 govern safe access. The procedures below specify required outcomes. Concrete mechanisms marked *proposal* require validation before adoption.

**Stage 7 amendments.** This document preserves the Stage 6 design
and implementation notes. The [approved decisions](2026-12-21-sumi-kura-stage7-design.md#owner-decisions)
supersede the earlier physical-access and menu rules. Inspection is
public only within the [current authority limits](2026-12-21-sumi-kura-stage7-authority.md).
Only a file owner can authorize private export. Keep, Discard and
rewind need separate administrator proofs for review and application.
The [execution rules](2026-12-21-sumi-kura-stage7-design.md#trial-and-rewind)
cover data version checks, stable credentials and exclusive publication.

## Entry and trust

Replace the [Stage 4 failure paths (§21, R96–R97)](2026-12-11-sumi-phase10-kurafs-design.md) with a usable recovery console. A missing block binding, failed storage service or unusable second-stage configuration must reach recovery without requiring the failed service to start successfully. Bound probes and retries. Distinguish missing devices, unreadable media, blank disks, invalid partition tables, incompatible formats and damaged pools. Never infer blankness from an error. Never silently substitute volatile storage.

* Hold **Shift** during startup to enter intentionally, before normal writable open or maintenance in the guest. The host's safe `sys` refresh (see Host and guest ordering) cannot see the key and may already have run. Provide a visible detection window and test held keys on both architectures. `dispd`, the only keyboard reader, latches either Shift key once per boot and passes the decision to `init` on request (6J-3, owner ruling 2026-12-19 Q4): the window is 1.5 s from the keyboard's attach; with no keyboard within 3 s of `dispd`'s start the answer is NoKeyboard and startup is normal. Shift counts as held when either Shift is down, with no key-up, when the window closes; pressing and releasing it inside the window does not count. Every boot pays the window. `init` asks with `STARTUP_KEY` on `/admin/display/startup-key`, which only its view reaches, and gets Held, NotHeld or NoKeyboard. Driver input from before the keyboard attaches is lost, and virtio-input sends no autorepeat, so on a virtual keyboard Shift must go down inside the window and stay down until it closes; a Shift held since before the attach is not seen. A PS/2 keyboard's typematic repeat is seen as held. Qualify firmware and virtual keyboard paths independently. A test flag alone does not demonstrate key detection.
* Boot healthy systems normally. Local damage, including a failed replica with a verified twin, allows normal startup when required services and ownership remain safe. Queue eligible repairs and deliver private notices. If the selected system cannot be trusted or the pool cannot support safe startup, enter recovery. Keep the independent boot route available on failed trial boots.
* Use the early boot module for supervisor, namespace, drivers, clock, display, one local console, storage tools, recovery UI, Fude and the boot-resident `kura` command. Run with no installed programs, graphical session, network service, `logind` or `accountd`. Serial recovery stays in Phase 10b. If the permanent boot module itself is lost, boot trusted external recovery media.
* Physical console access at boot gives passwordless access to all safely readable volumes, including private service storage. Explain this before browsing. Expose `/boot`, volatile `/tmp` and authorized read-only mounts under `/pool`, including `/pool/var/private/accountd`. Never leak this view into a normal session. End recovery by rebooting and discarding all handles.
* Enforce read-only inspection at the driver connection as well as in the engine. A shell must have no unrestricted writable block handle. Acquire exclusive, narrowly scoped write authority only for the confirmed operation. Close stale views and revalidate device identity, media generation, selected roots and maintenance guards before writing. A changed target invalidates consent. The host launcher may refresh only the sealed `sys` of an existing disk, and only when every safe-refresh condition in Host and guest ordering holds (owner ruling Q1, 2026-12-19); installation tools may not refresh a recovery source otherwise, and nothing may refresh or replay behind recovery's back.

### Host and guest ordering

Status (6F, extended and pinned by tests in 6J-1; owner ruling Q1,
2026-12-19: a rebuild refreshes `sys` on the run disk automatically, x86
like ARM, safely). Not yet run in a guest: no `cargo xtask run` or ARM boot of a refreshed disk has happened. Host tests only: `attach_tests` (1), `refresh_tests` (11, including the full disk, new alias, read-only-only, not-sealed and Degraded cases), `purge_tests` (1, a genuinely resumable purge) and two ARM tests (`disk_use`, `attach_existing`). Both interactive launchers take the image lock, then
call `kura::refresh_run_disk`, then attach the file as found, or attach
nothing if it is missing:

* x86 `cargo xtask run`
  ([main.rs](../../../xtask/src/main.rs), the `run` arm): `image::build` (ESP and
  ramdisk only), `kura::lock_run_disk`, `kura::refresh_run_disk`,
  `qemu::run_command`.
* Interactive ARM ([`attach_existing`](../../../xtask/src/arm_boot.rs),
  chosen by `disk_use`): the same three steps on
  `run/aarch64/disk.img`, then `qemu::attach_disk`.
* `kura::lock_run_disk` ([kura.rs](../../../xtask/src/kura.rs)) creates
  only the `.lock` file. It reads no pool and never creates or renames the
  image. It waits for another run to release the lock.
* `kura::refresh_sys` ([kura.rs](../../../xtask/src/kura.rs)) runs
  under that lock with QEMU not running. It opens the disk read-only
  first. Anything that open refuses is *unsafe*: no pool, not a Kura
  partition, a damaged partition table, a revision or feature this build
  cannot read, an active, torn or unreadable purge guard, a damaged
  fence, or no sealed `sys`. An unsafe disk is not written (zero bytes
  changed), the launcher prints why, and the disk is still attached as
  found, so the guest and recovery meet it exactly as it is. The launch is
  not aborted. A missing disk stays missing; the launcher prints how to
  make one. A safe disk gets `sys` brought up to the build in a single
  commit at the end, or none when the pool is not dirty (a current `sys`)
  (`Scope::SysOnly`): no other volume is written (not even `usr`
  directories), no volume is made, and no maintenance is replayed
  (`finish_maintenance` is called only from `keep_disk`); the one commit
  does run the engine's single drain step (`step_work`) that every commit
  runs. It is all or
  nothing: no intermediate commit and no retry on a full disk. Any
  failure after the read-write open (a full disk, say) drops the pool
  uncommitted, prints why, and attaches the disk as found with its old,
  whole `sys`; the launch is never stopped by a refresh. The pool is
  copy-on-write, so an unfinished sync only used free blocks no committed
  root names. A disk that opens read-only but not for writing (an unknown
  `ro_compat` bit, an exhausted ledger) is unsafe, not an error. A Degraded
  pool is refreshed, since it boots normally. A new alias (`bin/cc`, the
  linker) is written as a plain copy: the engine's `clone_file` commits
  earlier work, which would break all or nothing. The read-write open can
  still do what any read-write mount does outside a commit (zero
  service-volume extents due for release, repair a bad copy), so
  "unchanged" means the committed state, not every byte.

Boot path, both architectures: firmware (x86 q35 OVMF, ARM virt AAVMF;
`qemu::boot_devices` in [qemu.rs](../../../xtask/src/qemu.rs),
`arm_boot::command` in [arm_boot.rs](../../../xtask/src/arm_boot.rs)) loads Limine
`BOOTX64.EFI` or `BOOTAA64.EFI` from the ESP
(`image::assemble` and `image::limine_conf` in [image.rs](../../../xtask/src/image.rs)),
which starts the kernel (`kmain`,
[x86](../../../kernel/src/main.rs), line 55;
[ARM](../../../kernel/src/arch/aarch64/mod.rs), line 90). The kernel
starts `init` ([main](../../../user/init/src/main.rs), line 493), which
starts the first-stage children from `/boot`, then the second stage from
`/sys` (`system::second_stage`, called at user/init/src/main.rs line 643), which includes `kurafsd`.
The pool is first read in the guest.

Other host code that writes a disk image:

* `kura::keep_disk` ([kura.rs](../../../xtask/src/kura.rs)) is the
  only host path that renames, replays maintenance or recreates a run
  disk. Its one non-test caller is explicit ARM `build`
  ([`launch`](../../../xtask/src/arm_boot.rs), build branch); `keep_run_disk`
  (in `kura.rs`) is test-only.
* `kura::make_image`: ARM `build` and disposable scripted ARM boots
  (`launch`), ARM `boot-check` scratch disk (`check`),
  `cargo xtask screenshot` on x86 (`screenshot`), the test boot setup
  (the test-boot setup in `main.rs`), `kura-image` (`image_command` in [kura.rs](../../../xtask/src/kura.rs),
  explicit, `--fresh` optional).
* `kura::sync_sys`: the same ARM build, scripted and `boot-check` paths
  (`launch`, `check`), the screenshot and test-boot setups in `main.rs`, the compiler alias reboot
  check (`alias_reboot_check`), `shutdown::exchange`, `sdk/acceptance::check`. Each
  works on a disk under `target/` or a disposable copy.

Held Shift is not read by any of this; the host never sees the key, so
the refresh runs on a held-Shift launch too. It writes only the sealed
`sys`, which the recovery guest does not trust-by-newness, and it never
touches an unsafe disk. A held key can never suppress the refresh, because
it runs before QEMU starts; only a host flag could, and none exists.

For an existing recovery-capable disk, the lock, the guarded `sys`
refresh and the attach above are the whole pre-key path. Keep explicit disposable image creation a
separate operation. A missing device must remain missing for the recovery
guest. With Shift held,
enter inspection before the normal
[guest replay path](../../../user-std/kurafsd/src/mount.rs).
Without Shift, the existing authorized maintenance owner may resume
eligible work before normal writable admission. Do not bypass recovery
by aborting the host launch on a damaged source. Trace the entire interval
from host selection through the first console action on both targets.

If normal startup fails after a writer started, revoke and drain the
normal session, close handles and reacquire an exclusive read-only view
before exposing the rescue shell. If exclusivity is uncertain, require
a clean restart into rescue. Never promote an ordinary session in place.

Status (6J-5): `init` decides (invariant K-R3). With a rescue stage in the boot module (`/boot/etc/rescue.conf`, checked with the first stage by `sumi_config::rescue_stage`) it holds the first stage's `kurafsd` back, asks `dispd` for the Shift answer (`STARTUP_KEY`, at most 40 s, and not at all once `dispd` is not running; no answer is not held) and goes to rescue on Held before anything writes. Otherwise it starts `kurafsd`, reads its storage report (30 s for the first answer; `kurafsd` answers `Pending` from before it opens the pool, and each `Pending` renews the wait while it stays alive; no answer, a refusal or a crashed `kurafsd` is a failed storage service) and falls back to rescue on NoPool, Stopped, a second stage that is missing (NoSystem), not served (a failed storage service) or does not load, or `accountd` given up (owner ruling Q5); Degraded and ReadOnly start normally with a warning line. A fallback after `kurafsd` started stops the normal start in order; the rescue stage starts in place only if `kurafsd` exited within its `stop_wait` and an open of `/dev/blk0` without `WRITE` is admitted within 2 s (`sumi-blk` admits one writer alone or readers, a closing writer counting until its requests finish), else `init` logs the "restart holding Shift" line and starts nothing more (Q6). The menu's access is the stricter of the two reports. The rescue `kurafsd` publishes its tree below `/pool` and `storage` only, holds no code authority, and the rescue stage adds no other node yet. Host-tested; not yet run in a guest; no console yet (6J-6, 6J-7). *(Superseded for the console by the 6J-6 status below.)* The 6J-5 rulings (plan) are pending the owner, except ruling 3's Shift wait (40 s) and its normal-boot cost, accepted 2026-12-19; the storage wait's 30 s, now renewed by each `Pending` (ruling 8), and 6J-5b's rulings 8–13 are pending.

Status (6J-6, 6J-6b): the rescue stage adds `ramfsd` (`/tmp`), `rescued` and `console1`, and the shipped boot module holds Fude, `kura`, `ramfsd`, `rescued` and the menu `rescue` (invariant K-R4; a placeholder until 6J-7). `init` hands each `rescued` the cause and access; the console shows them and a notice of what it can read, asks no password, and starts the menu (6J-7, below) or Fude, in a view of `/boot`, `/tmp`, the clock and the read-only pool where the menu's Browse gate allows. No rescue node holds the code authority or a raw device, and `rescued`'s start waits for `/boot` alone. Since 6J-6b (owner ruling of 2026-12-19: its own unprivileged account) `init` starts `rescued` as the console's own unprivileged identity (uid and gid 90, no other group, an identity no account may have; the number is plan 6J-6b ruling 1, not yet seen by the owner), which every program it starts inherits, with no special right and no root bypass. **Not built:** the passwordless read of private files and service storage this section asks for. The rescue storage service applies owner and mode as for anyone, so the console reads only files open to everyone; home folders, private files and service data cannot be read, and service storage is not served. By the owner's ruling that read is a later step with its own narrow recovery-read permission (never a gate on uid 0). The console's notice says so. It is shown whenever the access after the menu's hold allows reads, not only when the pool is actually in the view (otherwise "Nothing on the disk is read now."; invariant K-R4's gap). Host-tested; not yet run in a guest.

## Admission before root selection

Apply the [purge interlock and sequence](2026-12-15-sumi-kura-purge-recovery.md#interlock-and-sequence) before **every** selection, including older roots, independent boot and destination opens. Read both guards. A single clear guard cannot override an active, malformed or unreadable twin. Preserve the existing bounds on replay. A larger pool qualification does not enlarge the purge protocol.

| Evidence | Access and response |
|---|---|
| Device absent or lost | Unavailable. Report device state, close stale clients and offer rescan. Do not retry writes against a replacement. |
| Active guard | Stop ordinary access. Only the existing authorized maintenance owner can resume from validated evidence under its exclusive lock. Reopen from scratch after both guards are clear. |
| Ambiguous guard, invalid replay evidence or no safe root | Stopped. Preserve the source. Permit bounded device diagnostics only. No browsing, export, repair, rewind, image refresh, format or override. |
| Safe read view but uncertain ownership or structural consistency | Read-only. Expose only independently validated paths. Never authorize repair, wipe, release or allocation from incomplete evidence. |
| Local damage with proven containment | Degraded. Serve verified bytes and identify affected ranges. Refuse unreadable ranges with IO. Quarantine or relocate only under the full ownership proof. |
| No known damage, safe admission | Normal startup eligible. Intentional recovery still opens read-only. Missing integrity history remains unknown. |

Use [K1 and the other Kura invariants](../../invariants.md#16-kura-phase-10). Preserve blind-slot and uncertain-map holds. An unreadable retained root forbids using an incomplete walk to authorize writes. A successful read of a subtree does not clear a stop. A proven blank new destination is a separate provisioning case.

### Storage report

Status (6J-4a): `kurafsd` reports how its start ended, so `init` can choose rescue without the storage service having to start successfully. On a storage connection (`/admin/kurafs-storage`, only in `init`'s view, K9) `StartupState` (`sumi_proto::storage`, ordinal 0x1103, no body and no handles) is answered with a `StorageReport`: two fixed bytes, an outcome and its detail, with no text.

| Outcome | Byte | Details |
|---|---|---|
| Pending | 1 | 0 only. Sent by `kurafsd` from before it opens the pool until its start ends, on every start (6J-5b, K9, K-R3); a client asks again until it has another answer. |
| Mounted | 2 | 1 Healthy, 2 Degraded, 3 ReadOnly (the public pool state's bytes) |
| NoPool | 3 | 1 NoDevice, 2 Blank, 3 NoPartition, 4 NoLabel, 5 Unsupported |
| Stopped | 4 | 1 Unreadable, 2 BadPartitionTable, 3 Damaged, 4 ActiveGuard, 5 AmbiguousGuard, 6 NoSafeRoot, 7 Failed |

Any other byte, a status other than `OK`, or a longer body is refused (`BAD_MESSAGE`). The classes match the rescue model's `Storage` (6J-2). NoPool is the no-pool state of R73 and R96: no device after the wait, no partition table, no Kura partition, no pool label, or an unknown format (a pool from before the installation record, 6L-1, is one: Unsupported, never written; owner ruling Q10). Stopped covers every other failure, any of which may hide a pool. A purge guard that is not clear is reported by the read-write start's guard replay. If the replay did not run (a read-only mount) or could not read the disk, the guard is ActiveGuard. If the replay ran, or rejected its evidence, the guard is AmbiguousGuard. A served pool reports Mounted with its shown state, or Stopped with Failed once it has failed. A client that gets no answer counts the service as Failed.

`kurafsd` retries transient failures before it reports: a device that is present but does not open, a disk error, or a replay that could not read. It makes 5 attempts in one process, waiting 100 ms after the first and doubling each time. Definite failures are reported at once. After any failure to open a pool, `kurafsd` stays up and logs the cause once. Every open and request below its nodes gets `IO`, apart from the storage connection that carries the report, so nothing waits on the pool. It no longer exits and restarts in a loop.

Status (6J-4b): `kurafsd rescue` serves the rescue console without writing (invariant K-R2). It opens `/dev/blk0` without `WRITE`, refuses every write and flush below the engine, and opens the pool read-only with no guard replay, purge resume or repair; a guard that is not clear keeps the pool closed (ActiveGuard). Its view publishes only the tree's nodes and the storage node and answers every change `ACCESS_DENIED`; reads are still F1's. On the storage connection `kura::rescue::GetStatus` (ordinal 0x1129, no body, no handles) answers 28 fixed bytes: the class above (never Pending), a mounted byte, the pool's UUID, the commit of the opened root and a read-only byte, the last 26 bytes zero without a pool. A mounted pool's class is its health from recorded evidence, not ReadOnly for the read-only mount. `init` starts it from the rescue stage since 6J-5 (above). No guest run. Not yet built: the passwordless read of every safely readable volume under `/pool`, which waits for the console's identity (6J-5 to 6J-7). Superseded in part by the 6J-6 status (above, under "Entry and trust"): the console exists and reads, since 6J-6b as its own unprivileged identity, under each file's owner and mode; the read of private files and service storage is still not built.

## Menu and confirmation

Show cause, device, pool, access mode, last verified information when available and actions currently safe. Keep unavailable actions visible with a reason. Support keyboard navigation, cancel, progress and an accessible shell with identical gates.

| Group | Actions |
|---|---|
| Storage | Inspect health, check and repair, browse and recover files |
| System | Start an earlier system once, rewind the pool, reinstall Sumi |
| Advanced | Recovery shell, disk utilities including format and erase-and-install, diagnostic history |
| Power | Restart, shut down |

Inspection and `kura check` never write, including health records and automatic repairs. The menu runs diagnosis first. Explicit repair, restore, reinstall and writable access require an explanation and affirmative console confirmation. For rewind, format or erase require a typed action and target identifier, for example `ERASE 7C42-A891`. Show capacity, affected volumes and consequences. Disambiguate collisions with full identity. Cancel is the safe default. Apply the same rules to shell commands. Never accept a stale confirmation after a replug or changed preview.

Status (6J-7): the menu `rescue` is built, host-tested, and runs nothing that writes (invariant K-R5). It shows the cause, the access and, when the pool may be read, the pool's public state (no device, pool identity or last verified information); every action stays visible with its reason (owner ruling Q3), up, down, Enter and Escape move through it, and only the shell is always enabled (rescan, diagnostic history and power have no route in rescue yet and say "Not available in this version.", so only the machine's power ends recovery). **Restricted pending the owner:** owner ruling 20 lets the passwordless console read only what is open to everyone, and damage details go to administrators only (6I), so Inspect health, check for damage and the rewind are shown disabled ("Needs a recovery-read permission that is not built yet."), the rescue `kurafsd` answers only the public state, and `kura` in rescue runs only `status`; "The menu runs diagnosis first" is not met. One switch (`sumi_rescue::ADMIN_READS`) turns on the inspection, the check (on a worker, with progress and cancel), the rewind's read-only list and preview of 6L-4 (with the export offer, "Not available in this version.", and the reason the rewind itself cannot run) and `kura status --details` and `kura check`. K-R2's rule stands unamended; its read-only confinement gained an exception for these read-only answers only. The rewind never runs, and `sumi-rescue` now builds a rewind confirmation only from the preview's own code (6L-4 ruling 5). **Not built:** starting or keeping a trial system from the menu (owner ruling Q12): it is a write to the pool, which the rescue `kurafsd` opens read-only (K-R2), and lifting that is more than a narrow amendment, so it is left for the owner (plan, 6J-7 rulings). The installation state is always "established" until 6M records a validated fresh one. Not yet run in a guest.

## Three different ways back

1. **Selected content.** Preview the snapshot, path, time and verified ranges. Restore only selected content to a safe writable target. Preserve the original on failure. Automatic repair requires independent bytes matching the exact expected checksum and identity under the live ownership proof. Shared damaged blocks provide no alternative. Different content always requires consent. Do not bypass purge or service snapshot restrictions.
2. **Trial system.** Offer only retained, sealed systems compatible with this boot module, architecture, storage format, account and service schemas. Boot the selected system once against current data. Never rewind homes or account state. Reject trials requiring irreversible migrations. *Proposal.* Persist a one-use selector bound to the exact system identity and previous default, consume and flush before handoff, and retain the prior default until startup succeeds and the operator explicitly promotes the trial. A failed or uncertain consume prevents handoff. A failed trial returns to the previous safe default or recovery. Ordinary writes during a successful trial persist.

   Status (6L-3b, owner ruling 2026-12-19: "Compatibility check: add one to `kura system try`, and to any trial choice, before the Stage 6 merge."; its scope is the coordinator's recommendation, to which the owner answered "Agree with your recommendations": "Offer or boot only sealed systems for this architecture whose pool format and feature bits this system can read, as the recovery spec requires. Refuse others with a clear message."): compatibility with the architecture, the storage format and the pool feature bits is checked from a manifest in each sealed system's tree (`etc/system`; format spec "System manifest (6L-3b)"; invariant K-L2, "Compatibility") wherever a trial is listed, armed, kept or served; a system without a readable manifest is refused. An incompatible trial that a start consumed is not booted: the start serves the default, as for any failed trial. Not yet checked: account and service schemas and irreversible migrations (nothing records them), and the boot module apart from its storage engine. xtask writes the manifest into every build's system (`etc/system`, both architectures), so a system staged from a build can be tried; a system sealed before 6L-3b cannot. Host tests only: not yet run in a guest. The plan's "Rulings the owner has not yet seen (6L-3b)" lists the choices made.
3. **Whole-pool rewind.** Enumerate only eligible retained commits. Preview via [read-only open_at](../../../crates/sumi-kurafs/src/pool.rs), showing commit identity, times, affected accounts and volumes, and reliable change counts or an explicit unknown. Warn that credentials, service state and user changes can revert. Offer external export first. No mandatory backup or implicit safety snapshot. After typed confirmation revalidate and use the engine's read-write rewind ordering, including invalidation of superseding slots and flush before reuse. No crossing a purge boundary. Reopen and verify the resulting root before normal startup. Invalidate trial selectors and maintenance checkpoints tied to discarded history. Commit numbers can recur after rewind.

### Selections across rewind

A commit number, a pathname or a record in a rewindable tree alone
cannot authorize a trial or first boot. Bind any durable one-shot
authority to installation identity and a consumption record outside
the rewindable state, or avoid persisting that authority entirely.
After rewind, an old unconsumed selector must not start a trial. A
pre-provisioning root must not re-enable administrator creation on an
established installation. Refuse such a target if the transition cannot
be reconciled. A trial requires a retained system pinned through the
decision and an independently bootable previous default. Normal startup
must not replace either with a host refresh.

Status (6L-4): the rewind preview is built in the engine, host-tested (invariant K-L3); since 6J-7 the rescue `kurafsd` can answer it on its own read-only request and the menu can show it, both behind the recovery-read switch, off pending the owner (Menu and confirmation). `rewind_targets` lists every retained root but the newest with every reason a rewind there is refused (current, a feature this build cannot write, before provisioning, unreadable, without the default system, older than a purge); `preview_rewind` previews an eligible root named by commit number and slot digest (numbers recur): the retained roots dropped, each changed volume with an exact count of changed files and directories or an explicit unknown, the accounts whose homes change, whether account credentials change, snapshots lost and restored, the trial selector's fate and the maintenance records that revert; `confirm_rewind` takes the typed `REWIND XXXX-XXXX` phrase derived from the binding of pool, installation record, newest root and target, and refuses it as stale once any of them changed. The rewind itself (6L-5) is not built; the menu's read-only list and preview, with the export offer disabled and no confirmation, wait for the recovery-read switch (see Menu and confirmation). The plan's "Rulings the owner has not yet seen (6L-4)" lists the choices made.

## Export and partial recovery

`kura copy-out` targets a distinct writable KuraFS or FAT32 disk in recovery only. No general second-pool adoption or normal-session mount. Reject aliases, overlapping partitions, ambiguous identities and the source device itself. Validate destination format, bounds and available space. Never implicitly format a destination. Explain that exported private data may become accessible to others.

* Traverse a pinned read-only view. Keep paths relative to the chosen destination, avoid traversal outside it and never silently overwrite files. Verify input against authoritative checksums, stream in bounded batches, flush, reopen and compare exported bytes before reporting success. Report per-file outcomes and continue independent files after localized errors. On destination loss or exhaustion stop affected writes and retain a truthful incomplete report.
* On KuraFS retain representable attributes under explicit destination authority. On FAT32 report missing ownership, mode and timestamp fidelity. Detect case collisions, unsupported names and files exceeding 4 GiB minus one byte before writing them. *Proposal.* Offer a collision-free rename with a mapping report and direct oversized files to KuraFS. Never truncate or silently split.
* Write to a clearly incomplete staging name, verify durable contents,
  then publish a collision-free final name. On FAT32 use an independently
  checkable completion record for interrupted exports. Do not assume rename
  is power-fail atomic. On restart independently validate any candidate
  before counting it complete. Preserve unrelated destination files.
* Default export includes only complete verified files. Explicit best-effort recovery creates a distinct `.partial` artifact and `.damage.txt` report with original length, verified and unreadable byte intervals, substitutions and reason. Preserve offsets. Label every zero-filled missing range separately from genuine sparse holes. If only a whole extent checksum is available, mark the entire unverifiable extent. A missing report or interrupted write cannot count as success. Never install a partial file over an original.

Status (6K-5): destination admission and export sessions are built over 6K-4's engine (invariant K-E3, `export::admit` and `export::session` of `sumi-kurafs-serve`). Only `/dev/blk1` is admitted (owner ruling Q8); the pool's own node and a disk carrying the source pool's label are the source device, every other Kura pool is refused, installation media (Q15) included, unless it is a Kura export disk (6K-4b, below), and every volume the engine refuses is refused, a FAT whose copies disagree included (owner ruling 2026-12-19); a dirty volume is admitted for checking only. The operator confirms the identity shown (a digest of the identity sectors, shown as the volume serial); one confirmation admits one session, and write rights are taken only after it passed, on a device inspected again; the session checks the identity again before it opens and before every write phase, and a swapped or changed disk, or one replugged during the session, ends it with nothing more written. Since 6K-1a `sumi-blk` reports a media generation and the export disk's driver ends its clients on a medium change (invariant D17); since 6K-1b the generation is part of the identity, so a medium change the driver saw between inspection and admission is refused as changed, while a change it does not see (a same-size backing swap) with the identity sectors unchanged is still admitted. K-R2 now reads "never writes the pool". Host-tested only: `blk1` in rescue is 6K-1, the wire, `kura copy-out` and the menu are 6K-6. The 6K-5 rulings (plan) are pending the owner.

Status (6K-4b): a KuraFS export destination is built (invariant K-E4, `export::kura` of `sumi-kurafs-serve`): a second, separately opened writable pool, admitted only when its content shows it to be an export disk (raw or the only GPT partition, exactly one live volume, a file volume `export`, no home being removed, no system, no installation record or one naming no default system, trial or provisioning), checked read-only before its writable open; installation media, system disks, other pools and the source pool stay refused. The "explicit destination authority" is the operator's consent to that disk (K-E3), given on a line that says files keep their owners and permissions. Files exported to it keep the source's owner, group, mode and exact modification time (owner-accepted by default, 2026-12-19), but set-id bits only once a file is complete and verified, set on its staging copy just before the rename that gives it its name, so it never has its name without them (never on a partial copy, nor on a staging copy before its readback matched; the coordinator's direction of 2026-12-20); what the export makes belongs to the exporting account (0700/0600); it commits at each flush, at `kurafsd`'s dirty and call bounds (every call that reserves room counted) and to retry a call refused for room (with the keep shortened to four roots, so what older roots hold comes free: this pool alone opts in to giving history for room), so no file is held in memory whole; its free space is what the pool's own reservation rule lets file data take, and the engine checks that each file leaves two records' room, so a job larger than the disk exports what fits and refuses the rest file by file, in every case tried without stopping for its record (`NoSpaceForRecord` stays possible near full: K-E4's gaps); and damage found on it stops every write (6K-4 ruling 17, accepted by the owner 2026-12-19). `Session::open_kura` opens it through the same guarded session. Host-tested only; no tool prepares an export pool yet, and the 6K-4b rulings (plan) are pending the owner.

Status (6K-1a): the export disk is wired up to the device: `devd` binds a second virtio-blk function (PCI `00:08.0`) at `/dev/blk1` in every start, the system disk is named by its address, and no view keeps `/dev/blk1` but the rescue `kurafsd`'s, as an optional keep, or, as for `/dev/blk0`, a `raw_disk = yes` node's in an image without `kurafsd` (invariants K10, K-R3). Its driver ends every client on a medium change and reports a generation that only grows (D17); the system disk's driver behaves as before. Nothing opens `/dev/blk1` yet: the device adapter, admission's openers, the generation in the identity, owner keys and expiry are 6K-1b, the wire and the menu 6K-6. No guest run (the `rescue-export` boot is queued).

Status (6K-1b): the rescue `kurafsd` holds the export disk's admission and its one session for the pool it mounted (`export.rs`): its context is `/dev/blk0` and that pool's UUID, inspection opens `/dev/blk1` without write rights, admission opens it with them only after the consent and the busy check, the device reports its driver's media generation, which the identity binds, a closed connection ends its session and an admitted session not opened in time expires on the loop's clock. The start logs whether an export disk is present (`rescue: export disk /dev/blk1, N sectors` or `rescue: no export disk`), opening it once without write rights. `/dev/blk0` stays behind `ReadOnlyDisk`. Nothing reaches admission from the wire before 6K-6 (the requests, the console's confirmation, `Watch`). Host-tested over a fake driver; the `rescue-export` and `rescue-export-pool` boots (the latter a rescue on a pool) are queued.

Status (6K-6a): the export's requests and its plan are built in the rescue `kurafsd` (invariant K-E3, "The wire"): on the console's tree connection to a folder, `Inspect` shows the export disk, `Admit` takes the operator's confirmation of the digest shown, `Plan` selects only what everyone may read (owner ruling 20; whether more may be exported is an open owner question) and plans the export into a target folder with every file left out, refused, renamed or left on the disk counted and listed, and the engine's warnings; `End` lets the disk go. The job id is derived from the source, the folder and the target, so the same export resumes on rerun (open owner question). FAT times are written in the pool's own zone. Nothing is run: the run, its `Watch` and cancel are 6K-6b, the menu flow 6K-6c, `kura copy-out` and the boots 6K-6d. The pool is not written; the export disk is opened with write rights only inside an admitted session, and only opening a Kura export pool may settle its last session there. Host-tested only; the plan's "Choices the owner has not seen (6K-6a)" lists the choices made.

## Provisioning and interruption

Use trusted compatible installation media for system payloads. Validate source identity, integrity, architecture, version and compatibility before mutation. A checksum supplied solely by untrusted media cannot establish trust. *Proposal.* Pin a trusted manifest verifier in the independent boot set and qualify rejection of altered payloads and wrong architectures before enabling reinstall.

| Operation | Publication and restart rule |
|---|---|
| Reinstall system | Stage and verify a new sealed system separately. Preserve accounts, homes, service state and compatible snapshots. Refuse incompatible preservation or insufficient staging space. Select only a complete verified system. Keep the old selection until publication and return to recovery if neither is safe. |
| Format or erase-and-install | Require independent eligibility and typed confirmation. State that logical erase cannot guarantee physical sanitization. After destructive work begins never promise rollback. A cut leaves an incomplete install in recovery, never a silently resumed erase. Format alone does not create an administrator. |
| First boot | Enter minimal console provisioning only for an explicitly initialized fresh install. Collect the first administrator locally, write account state directly to protected service storage and publish consistent public account files. Verify durable completion before enabling login. After interruption reconcile durable state before retrying. Never create duplicate admins or treat a missing existing database as first boot. |
| Repair, relocation or conversion | Revalidate source, target and retained ownership on restart. Preserve the verified source until publication is proven. Repeated failures retain quarantine and surface unresolved damage. |
| Flush failure, timeout or lost acknowledgement | Stop the writer, describe completed and uncertain phases, preserve unclean shutdown status and require fresh admission. Do not blindly replay a destructive request or claim that nothing changed. |

Remove the empty-storage fallback in
[accountd](../../../user-std/accountd/src/main.rs) for installed systems.
Use a separately validated fresh-install state. Publish the protected
account record and completion evidence durably before enabling login.
Recover public account files from that record after a cut. Reconcile
ambiguous completion without rerunning administrator creation.

Retire [seed_of](../../../xtask/src/image.rs) as the credential path. Replace the boot-image dependency of [write_seed and sync_sys](../../../xtask/src/kura.rs) with explicit direct provisioning and guarded system selection. No permanent ESP, boot module, diagnostics or recovery history may contain account seeds or hashes. Development fixtures may inject isolated accounts directly into disposable pools. General graphical setup, settings reset and the update service remain outside Stage 6.

Status (6M-2): the seed path is retired as the credential path (invariant K-R6). No boot module or ESP holds account files or hashes on either architecture, the rescue set included: xtask makes each image's accounts for its source on the Mac, keeps them in its memory as the image's seed and writes them directly into each new pool it makes (`make_image`, `write_seed`), and `check_no_accounts` fails any build whose boot module would hold an account file, a `private/` entry or a whole Argon2 PHC string, before its ramdisk is written to an ESP (`write_initrd` is the one writer). `seed_of` is gone; `console.conf` still travels in the boot module. `accountd`'s empty-storage and no-storage fallbacks are removed: it starts only from its storage's record, and a storage holding none makes it exit 6 (`no account record in /var/private/accountd: not a first boot`), so `init` gives up on it and starts the recovery console for missing accounts (K-R3); no shipped node holds the grant `private`, and `kurafsd` no longer reads `/boot/etc`. Fude reads `passwd` and `group` from `/etc` only. The owner's commands are unchanged (`kura-image` and `desktop --login` still read `conf/accounts.local` and write it straight into the new pool); the owner's persistent run disk made by `kura-image` counts as a development pool, provisioned by xtask until 6M-3, since no console provisioning exists before then (6M-2 choice 17; revisited by 6M-3a ruling 10: still seeded by default pending owner question Q1, and seeded pools are now marked provisioned). Diagnostics and recovery history: no log line holds a hash (`accountd`'s start lines name only counts and its storage path), the recovery console serves no service volume (K-R4), so not `accountd`'s storage, and xtask never prints a hash (A1); diagnostic history itself is not built yet (the recovery menu says "Not available in this version", 6J-7). `sync_sys` never depended on the seed: it writes `sys` (and, for build output, the `usr` folders), never `service/accountd` or `etc`. Guarded system selection is 6L-2's work, not this increment's. Not built here: the separately validated fresh-install state, console creation of the first administrator, its completion evidence and reconciliation (6M-3). Host-tested only: no guest boot of this candidate has run; the whole boot suite is owed on both architectures, the queued `normal-noaccounts` boot included, and with it the first scan of real built programs for a whole hash. The plan's "Rulings the owner has not yet seen (6M-2)" lists the choices made.

Status (6M-3a): the separately validated fresh-install state is built (invariant K-L1, "Fresh"). It is flag bit 2 of the installation record, outside every rewindable tree: only `Pool::format_fresh_install` sets it, and `mark_provisioned`, the completion evidence, clears it in the same durable record change. Nothing sets it again, so a lost account database on a provisioned pool is never a first boot, and no rewind can re-enable administrator creation: a fresh pool refuses every writable rewind (`AwaitingFirstAdministrator`), and a provisioned one refuses every root below its boundary. `kurafsd` answers the state and records completion only on `accountd`'s storage root (`INSTALL_STATE`, `PROVISION`). xtask marks every pool it seeds provisioned at the commit that holds its accounts, and `cargo xtask kura-image --first-boot` makes a fresh pool with no account file. `--first-boot` is optional and replaces an existing Kura disk only with `--fresh`; until 6M-3b such a disk boots to the recovery console for missing accounts. Not built yet (6M-3b), of the "First boot" row: console provisioning itself (`accountd`'s setup mode and the dialogue that collects the first administrator), account state written directly to protected service storage with consistent public account files, durable completion verified before login is enabled, reconciliation after an interruption, and never a duplicate administrator; and the boots. Host-tested only; the recovery stage writes nothing for any of it. The plan's "Rulings the owner has not yet seen (6M-3a)" lists the choices made and the owner questions still open.

Status (6M-3b-1): `accountd`'s side is built (invariant K-R7). This replaces the 6M-3a line's prediction that a first-boot disk boots to the recovery console until 6M-3b: it is now expected to wait in `accountd`'s setup mode, with nothing to ask for the administrator until 6M-3b-2 (not booted). At start it asks the installation state; on a writable fresh installation with no account record it waits in a setup mode where nobody logs in, and takes the first administrator only on `/admin/accounts/setup`, which only `logind`'s view keeps. It saves the record, reads it back, and asks `kurafsd` to make the record's homes and mark provisioning complete before it enables login. A record found on a pool not yet marked is only completed, never created again; on a read-only fresh installation it is not served at all (login waits for the mark), and a missing record on any other pool still goes to the recovery console. One exception keeps an older pool booting: a pool from before 6M-3a (not fresh, no boundary, its accounts written by xtask) opened read-only is served unmarked, as an established installation booted read-only by choice, and marked at its next writable start (6M-3b-1 ruling 21). The console dialogue in `logind` and the guest boots are 6M-3b-2; nothing has booted a fresh installation yet.

Status (6M-3b-2): the console provisioning is built, host-tested and not booted (invariant K-R7). Each text console started before `logind` knows the installation is established asks `accountd` the setup state before the login prompt; while the administrator is wanted it asks the account name, the full name, the password twice and a typed `yes`, checks each as typed, and sends one `CREATE_FIRST_ADMIN`, answered only after the record is saved, read back and provisioning marked. Then, or once any console learns the installation has its accounts (every console still asking a question or waiting is told, and says that an administrator was created on another console), the console shows the login prompt. A console that finds another console creating it waits; a failure waits and asks again, so a restarted `accountd` decides from what is on disk. The recovery console's `rescue` name is refused. The graphical login screen asks for no login meanwhile and points to console 1. The recovery stage still writes nothing for any of it. The `normal-firstboot` boot (the administrator made at console 1, a login, then the same disk again served from storage) and the `normal-firstboot-cut` boot (a saved record left unmarked: completed, never created, then a login) are written and queued, not run.

### Installation media

Owner rulings of 2026-12-19: the trust anchor is a digest pinned in the
boot module, so reinstall works only from media of the same build, and
signatures come in Phase 10b (Q14); the media is a Kura pool on `blk1`
with a volume `install` (Q15); reinstall writes only sealed system
content and the ESP stays with xtask (Q16). Increment 6M-1 defines the
format and the check in the `no_std` crate
[`sumi-install`](../../../crates/sumi-install/src/lib.rs) and builds them
from the `sys` file list in [xtask](../../../xtask/src/install.rs)
(invariant K-R1). Increment 6M-1b packs the pin into the boot module of
every build that holds `sys` on Kura, once that `sys` is final
([`boot_module`](../../../xtask/src/image.rs)). Status: host-tested; the
guest check (`checker` reads `/boot/etc/install.pin` strictly in the login
boot) is written and queued for a guest run, not run.

* **Layout.** The volume `install` holds the manifest at `manifest` and
  each entry's bytes at `sys/<path>`. Nothing else on the media is read.
* **Manifest.** Little-endian, one byte form: `SUMIINST`, `version: u16`
  (1), `arch: u8` (1 x86_64, 2 aarch64), a zero byte, `label_len: u16`
  and the label (1 to 64 printable ASCII bytes naming the build), `count:
  u32` (1 to 16 384), then per entry `path_len: u16`, the path, `mode:
  u16`, `size: u64` and a 32-byte content digest, and nothing after.
  Entries are sorted by path bytes, each unique, none a folder of
  another. A path is 1 to 1024 printable ASCII bytes of components of 1
  to 255 bytes, none `.`, `..` or `.versions` (a name Kura keeps),
  separated by single `/`. A mode carries
  permission bits only (at most `0o777`). Sizes must not overflow `u64`
  in total. The whole manifest is at most 4 MiB. Every other byte string
  is refused with a typed error; a version other than 1 is refused before
  anything after it is read.
* **Digests.** The manifest digest is BLAKE3 keyed with
  `org.sumi.install.manifest.v1` over the manifest's bytes. A content
  digest is BLAKE3 keyed with `org.sumi.install.content.v1` over a file's
  bytes. BLAKE3 is the hash the pool's own checksums use; the keys keep the
  two digests apart.
* **Pin.** The boot module carries `etc/install.pin` (6M-1b), made from
  the manifest of the build's final `sys` (test files an image adds
  included, the system manifest `etc/system` too), three lines each ended
  by a newline: `sumi install pin 1`, `arch
  <x86_64|aarch64>` and `manifest <64 lowercase hex digits>`. Any other form
  is refused.
* **Verification.** Refuse a manifest over 4 MiB unread. Compare its digest
  with the pin before decoding it; on a mismatch, read only its header to
  say whether it claims another architecture, and refuse it either way.
  Decode the matching bytes strictly and refuse them if their architecture
  is not the pin's. Before writing a file, check its length against its
  entry, then its digest; content may be hashed as it streams. Refuse
  missing, corrupt and wrong-architecture media before any write.
* **At the Stage 6 handoff.** The [Stage 7E contract](2026-12-21-sumi-kura-stage7-design.md#preserving-reinstall-and-blank-installation)
  supersedes the following list for preserving reinstall. Erase is deferred.
  Stage 6 left media creation, rescue reads, staging and selection to
  6M-4 and 6M-5. Its manifest supplied only a format version. Before a
  preserving reinstall writes, 6M-4 must check the pool's format and its
  account and service schemas against the payload, refuse an incompatible
  preservation, and test both with fixtures. The same-build pin makes the
  payload match the boot module, not the pool a later build may have
  migrated.

## Acceptance journeys

On x86_64 and AArch64 exercise actual keyboard entry and automatic fallback without a usable installed system. Install, provision, create another user, write files and snapshots, damage selected copies, inspect, export to both formats, reinstall, log in and independently compare preserved bytes and accounts. Validate FAT32 externally. Repeat with blank and missing media, damaged GPT, unsupported format, broken account storage, active and ambiguous guards, failed trial, declined confirmation, stale target, insufficient space, partial export and interrupted reinstall. Check source bytes before and after refused operations. Inject a second interruption during recovery and a failed final flush. Verify that successful trial promotion and rewind select exactly the intended state. These are future qualification requirements. Long runs await explicit user authorization.
