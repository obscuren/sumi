# Stage 6 · Recovery and failure states

**17 December 2026 · Design for implementation.** Q11–Q18 and Q25 govern the operator experience. Q2–Q5, Q8 and Q22 govern safe access. The procedures below specify required outcomes. Concrete mechanisms marked *proposal* require validation before adoption.

## Entry and trust

Replace the [Stage 4 failure paths (§21, R96–R97)](2026-12-11-sumi-phase10-kurafs-design.md) with a usable recovery console. A missing block binding, failed storage service or unusable second-stage configuration must reach recovery without requiring the failed service to start successfully. Bound probes and retries. Distinguish missing devices, unreadable media, blank disks, invalid partition tables, incompatible formats and damaged pools. Never infer blankness from an error. Never silently substitute volatile storage.

* Hold **Shift** during startup to enter intentionally, before normal writable open, maintenance or system refresh. Provide a visible detection window and test held keys on both architectures. *Proposal.* Latch either Shift key in early input initialization and pass the decision to the boot supervisor. Qualify firmware and virtual keyboard paths independently. A test flag alone does not demonstrate key detection.
* Boot healthy systems normally. Local damage, including a failed replica with a verified twin, allows normal startup when required services and ownership remain safe. Queue eligible repairs and deliver private notices. If the selected system cannot be trusted or the pool cannot support safe startup, enter recovery. Keep the independent boot route available on failed trial boots.
* Use the early boot module for supervisor, namespace, drivers, clock, display, one local console, storage tools, recovery UI, Fude and the boot-resident `kura` command. Run with no installed programs, graphical session, network service, `logind` or `accountd`. Serial recovery stays in Phase 10b. If the permanent boot module itself is lost, boot trusted external recovery media.
* Physical console access at boot gives passwordless access to all safely readable volumes, including private service storage. Explain this before browsing. Expose `/boot`, volatile `/tmp` and authorized read-only mounts under `/pool`, including `/pool/var/private/accountd`. Never leak this view into a normal session. End recovery by rebooting and discarding all handles.
* Enforce read-only inspection at the driver connection as well as in the engine. A shell must have no unrestricted writable block handle. Acquire exclusive, narrowly scoped write authority only for the confirmed operation. Close stale views and revalidate device identity, media generation, selected roots and maintenance guards before writing. A changed target invalidates consent. Neither the host launcher nor installation tools may refresh the source behind recovery's back.

### Host and guest ordering

The existing [x86 launcher](../../../xtask/src/main.rs) and
[ARM launcher](../../../xtask/src/arm_boot.rs) can call
[keep_disk and sync_sys](../../../xtask/src/kura.rs) before the guest
receives input. For an existing recovery-capable disk, take the lock and
attach the original unchanged. Move refresh, replacement, automatic
creation and maintenance replay out of that pre-key path. Preserve
explicit disposable image creation as a separate operation. A missing
device must remain missing for the recovery guest. With Shift held,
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

## Menu and confirmation

Show cause, device, pool, access mode, last verified information when available and actions currently safe. Keep unavailable actions visible with a reason. Support keyboard navigation, cancel, progress and an accessible shell with identical gates.

| Group | Actions |
|---|---|
| Storage | Inspect health, check and repair, browse and recover files |
| System | Start an earlier system once, rewind the pool, reinstall Sumi |
| Advanced | Recovery shell, disk utilities including format and erase-and-install, diagnostic history |
| Power | Restart, shut down |

Inspection and `kura check` never write, including health records and automatic repairs. The menu runs diagnosis first. Explicit repair, restore, reinstall and writable access require an explanation and affirmative console confirmation. For rewind, format or erase require a typed action and target identifier, for example `ERASE 7C42-A891`. Show capacity, affected volumes and consequences. Disambiguate collisions with full identity. Cancel is the safe default. Apply the same rules to shell commands. Never accept a stale confirmation after a replug or changed preview.

## Three different ways back

1. **Selected content.** Preview the snapshot, path, time and verified ranges. Restore only selected content to a safe writable target. Preserve the original on failure. Automatic repair requires independent bytes matching the exact expected checksum and identity under the live ownership proof. Shared damaged blocks provide no alternative. Different content always requires consent. Do not bypass purge or service snapshot restrictions.
2. **Trial system.** Offer only retained, sealed systems compatible with this boot module, architecture, storage format, account and service schemas. Boot the selected system once against current data. Never rewind homes or account state. Reject trials requiring irreversible migrations. *Proposal.* Persist a one-use selector bound to the exact system identity and previous default, consume and flush before handoff, and retain the prior default until startup succeeds and the operator explicitly promotes the trial. A failed or uncertain consume prevents handoff. A failed trial returns to the previous safe default or recovery. Ordinary writes during a successful trial persist.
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

## Acceptance journeys

On x86_64 and AArch64 exercise actual keyboard entry and automatic fallback without a usable installed system. Install, provision, create another user, write files and snapshots, damage selected copies, inspect, export to both formats, reinstall, log in and independently compare preserved bytes and accounts. Validate FAT32 externally. Repeat with blank and missing media, damaged GPT, unsupported format, broken account storage, active and ambiguous guards, failed trial, declined confirmation, stale target, insufficient space, partial export and interrupted reinstall. Check source bytes before and after refused operations. Inject a second interruption during recovery and a failed final flush. Verify that successful trial promotion and rewind select exactly the intended state. These are future qualification requirements. Long runs await explicit user authorization.
