---
title: How recovery authorizes one read
description: Follow a password check to a read-only KuraFS root and learn when a recovery export can reuse a previous copy.
audience: internals
subsystem: kurafs
topic: independent-recovery
status: current
order: 50
verified_at: "a748e033c1d2dbb740ef29744af6d4bfed9ff091"
sources:
  - user-std/kurafsd/src/mount.rs
  - crates/sumi-proto/src/kura/rescue/blank.rs
  - crates/sumi-proto/src/block.rs
  - crates/sumi-blk/src/lib.rs
  - crates/sumi-kurafs/src/pool/recovery/blank.rs
  - crates/sumi-kurafs/src/pool/recovery/blank/tests.rs
  - user-std/kurafsd/src/blk.rs
  - user-std/kurafsd/src/report.rs
  - user-std/kurafsd/src/rescue/blank.rs
  - user-std/kurafsd/src/rescue/blank/tests.rs
  - user-std/rescued/src/session.rs
  - user-std/rescued/src/main.rs
  - user-std/rescue/src/blank.rs
  - user-std/accountd/src/setup.rs
  - user-std/accountd/src/store.rs
  - xtask/src/qemu.rs
  - xtask/src/kura/refresh_tests.rs
  - crates/sumi-install/src/lib.rs
  - crates/sumi-kurafs/src/pool/install.rs
  - crates/sumi-kurafs/src/pool/recovery/reinstall.rs
  - crates/sumi-kurafs/src/pool/recovery/reinstall/tests.rs
  - crates/sumi-kurafs-serve/examples/recovery_actions/reinstall.rs
  - docs/superpowers/plans/2026-12-21-sumi-kura-stage7-qualification.md
  - crates/sumi-kurafs/src/pool/replacement.rs
  - user-std/kurafsd/src/main.rs
  - user-std/kurafsd/src/rescue/install.rs
  - user-std/kurafsd/src/system.rs
  - crates/sumi-supervise/src/latch.rs
  - crates/sumi-proto/src/storage/latch.rs
  - crates/sumi-proto/src/screen/login.rs
  - user/init/src/graphical.rs
  - user/init/src/system.rs
  - user-std/logind/src/main.rs
  - user-std/logind/src/console.rs
  - user-std/logind/src/dialogue.rs
  - user-std/logind/src/program/graphical.rs
  - user-std/dispd/src/login.rs
  - user-std/dispd/src/program/login.rs
  - user-std/dispd/src/state/greeter.rs
  - crates/sumi-accounts/src/files.rs
  - crates/sumi-accounts/src/lib.rs
  - user-std/accountd/src/recovery/tests.rs
  - crates/sumi-kurafs/src/pool/recovery.rs
  - crates/sumi-kurafs/src/pool/recovery/tests.rs
  - crates/sumi-kurafs/src/pool/compat/data.rs
  - crates/sumi-kurafs/src/pool/compat/data/desktop.rs
  - crates/sumi-kurafs/src/format/system.rs
  - crates/sumi-proto/src/kura/rescue/action.rs
  - crates/sumi-proto/src/kura/tests/rescue.rs
  - user-std/kurafsd/src/rescue/actions.rs
  - user-std/kurafsd/src/rescue/tests/source.rs
  - user-std/kurafsd/src/serve.rs
  - user-std/kurafsd/src/conn.rs
  - user/sumi-rt/src/serve.rs
  - crates/sumi-kurafs/src/gpt.rs
  - user-std/kurafsd/src/export/wire/damage.rs
  - crates/sumi-kurafs-serve/examples/export_disks.rs
  - docs/invariants.md
  - docs/superpowers/specs/2026-12-21-sumi-kura-stage7-authority.md
  - docs/superpowers/specs/2026-12-21-sumi-kura-stage7-grants.md
  - crates/sumi-kurafs/src/ring.rs
  - crates/sumi-kurafs/src/disk.rs
  - crates/sumi-fat/src/dir.rs
  - crates/sumi-fat/src/lib.rs
  - crates/sumi-fat/src/volume.rs
  - crates/sumi-fat/tests/names.rs
  - crates/sumi-kurafs/src/pool.rs
  - crates/sumi-kurafs/src/pool/rewind.rs
  - crates/sumi-kurafs/src/pool/rewind/tests.rs
  - crates/sumi-kurafs-serve/src/management/maintenance/check.rs
  - crates/sumi-kurafs-serve/src/management/maintenance/tests/rescue.rs
  - crates/sumi-kurafs-serve/src/export.rs
  - crates/sumi-kurafs-serve/src/export/
  - crates/sumi-kurafs-serve/tests/export/
  - crates/sumi-proto/src/kura/rescue/export.rs
  - user-std/kurafsd/src/export.rs
  - user-std/kurafsd/src/export/wire.rs
  - user-std/rescue/src/export.rs
  - user-std/rescue/src/export/screens.rs
  - docs/superpowers/specs/2026-12-21-sumi-kura-stage7-design.md
  - crates/sumi-proto/src/rescue/password.rs
  - user/conf/rescue.conf
  - user/conf/policy.conf
  - user/init/src/boot.rs
  - user/init/src/verifier.rs
  - user-std/accountd/src/check.rs
  - user-std/accountd/src/recovery.rs
  - user-std/kurafsd/src/rescue.rs
  - user-std/kurafsd/src/rescue/authority.rs
  - user-std/kurafsd/src/rescue/authority/tests.rs
  - user-std/kurafsd/src/rescue/inputs.rs
  - user-std/kurafsd/src/rescue/password.rs
  - user-std/kurafsd/src/rescue/password/guest.rs
  - user-std/kurafsd/src/rescue/tests.rs
  - user-std/rescue/src/proof.rs
---

# How recovery authorizes one read

An administrator changed a password at commit 4. After a disk fault,
the computer can read commit 3. Should recovery accept the password
stored there? To answer, we need to distinguish the data a filesystem
can still show from the account information it can trust.

Assume familiarity with files, processes and message passing. This
chapter traces the **Sumi 0.1.0 development build with KuraFS Stages 7B through 7F**.
By the end you should be able to identify the evidence for a current
account, follow a single authorized read and predict the result of a
power cut at each step. The export example applies those decisions
to a second disk that may hold copies from an earlier boot. The
installation example asks how to recognize a complete system when
there was no previous root to fall back to.

## Which root is current?

A **root** identifies the trees representing a committed filesystem
state. KuraFS writes changed blocks separately and publishes a new
root through a **slot** in a circular set of records called the ring.
Two copies of a position can differ if power fails between writes.
An opener checks slots and selects the newest valid root it can see.
See [how a saved file survives an edit](file-recovery.md) for the block
sharing and commit rules.

Consider the [hidden account update test](../../../crates/sumi-kurafs/src/pool/rewind/tests.rs)
`a_hidden_account_update_cannot_authorize_recovery`. Its five-byte
markers stand in for two versions of an account file. The test
provisions at commit 2, adds the first marker at 3 and replaces it at 4.

| Evidence when opening the test disk | Marker read through the mount | Can this root supply current account evidence? |
| --- | --- | --- |
| Both copies readable and valid | Commit 4 | Yes, subject to the remaining account checks |
| One copy at 4 returns an I/O error | Commit 4 | No |
| Both copies at 4 return I/O errors | Commit 3 | No |
| One damaged copy at 4 and its twin unreadable | Commit 3 | No |
| Explicitly open commit 3 on the intact image | Commit 3 | No |

Why refuse even when one readable copy names 4? The missing copy could
be the only record of a newer state. Reopening the disk twice can produce
the same stale answer. [Ring admission](../../../crates/sumi-kurafs/src/ring.rs)
records uncertainty when a read fails, a nonempty slot fails to decode
or a recent commit appears in the wrong position. An all-zero slot is
ordinary empty space. [`Pool::recovery_head`](../../../crates/sumi-kurafs/src/pool/rewind.rs)
requires a complete survey and the newest root. It also checks the
conditions for identifying a single-device, read-only committed root.
These stricter checks apply to recovery authority. A readable public
view can survive failure of those checks (K-R2, K-R5, K-R6).

## Who can read what?

On explicit recovery entry, [init](../../../user/init/src/boot.rs) starts
the recovery services from the boot module. After a failed ordinary
startup it first requires the previous writer to stop and its device
requests to drain. If it cannot establish that, the safe outcome is a
restart instruction (K-R3). Only the storage service, `kurafsd`, opens
the raw source. Both its device connection and its engine view reject
writes. The console receives a read-only namespace (K10, K-R2, K-R4).

A **public check** advances one bounded portion of a scan per poll.
The [check session](../../../crates/sumi-kurafs-serve/src/management/maintenance/check.rs)
binds the initiating connection, the kernel's description of the sender
and an opaque continuation token. The service compares the completed
scan's pool and commit with the ones being checked. It chooses fixed
public text before formatting any administrative details. A finding
can change the service's knowledge in memory. Recovery writes no repair
or scan result to the source. Losing the connection ends the scan.

A **protected read** asks for a detailed report, a list of retained roots
or a preview of one root. The [verifier](../../../user-std/accountd/src/check.rs)
is a boot-only build of the account service. It has no login node and
cannot open the filesystem itself. Init privately connects it to the
admitted storage process. Keeping one verifier across rescans preserves
per-name rate limits. A rescan replaces the mount, connections and
pending requests. A failed verifier leaves public inspection available
(A1–A3, K9, K-R6).

## Follow one request

The [mounted service test](../../../user-std/kurafsd/src/rescue/tests.rs)
`each_protected_wire_reply_requires_its_own_exact_verdict` uses directory
connection 6, mount 42, media generation 0 and a synthetic administrator
with user ID 1000. Its head is commit 2. Follow its list request, adding
the actual guest exchange at the point where the test supplies a verdict.

```mermaid
flowchart TD
    Idle[No pending request] -->|BeginRead on connection 6| Waiting[Waiting for this list request]
    Waiting -->|Same request and private verification| Approved[Approved for one list]
    Waiting -->|Cancel, expiry or refusal| Idle
    Approved -->|Consume before dispatch| Spent[Permission spent]
    Approved -->|Expiry or connection loss| Idle
    Spent -->|Matching caller and survey| Reply[Return checked list]
    Spent -->|Mismatch or read failure| Denied[Withhold list]
    Reply --> Idle
    Denied --> Idle
```

**Figure 1. Lifetime of the storage service's permission.** The service
clears the permission before the protected read runs. Even a failed
read needs another prompt. Loss of the mount destroys all these states.
Public checks never enter this sequence.

1. The [request handler](../../../user-std/kurafsd/src/rescue/password.rs)
   binds the opener, sender, connection, mount, device and installation
   to one operation. It identifies the source by the pool, commit 2
   and the digest of the complete slot. Commit numbers can recur after
   rewind. A preview would also bind the selected target's commit and
   digest. A successful `BeginRead` allows the console to ask for input.
2. The [foreground prompt](../../../user-std/rescue/src/proof.rs) hides
   both fields and queues one password message on a separate channel.
   It sends the receiving end with the same list request. While the
   operator types, storage can still handle public work.
3. [Storage](../../../user-std/kurafsd/src/rescue/password/guest.rs)
   checks the live head and installation against the mount. It reads
   only `passwd`, `group`, `hashes` and `retired` in the private
   `service/accountd` volume. The [input checks](../../../user-std/kurafsd/src/rescue/inputs.rs)
   reject links, unexpected ownership or mode, and a pending save
   marked by `new.ready`. Recovery never finishes an interrupted save
   or reconstructs accounts from public copies (K-R6, K-R7).
4. Storage gives the verifier a read-only memory handle, the password
   receiver and one fresh reply channel. It retains the writable memory
   handle for clearing the copied bytes. The verifier checks the password
   sender against the storage request, verifies the account and applies
   the boot module's `kura.maintenance` policy. On success it sends the
   user ID privately. The console receives no credential or reusable
   approval.
5. [`Authority::consume`](../../../user-std/kurafsd/src/rescue/authority.rs)
   removes the pending entry and checks the current request and principal.
   Only a match dispatches the stored operation. The engine compares the
   live survey with the mounted root and installation record. The latter
   can change independently of the commit number. A returned list allows
   the operator to choose commit 1 for a separate, newly authenticated
   preview. A change requires a separate exchange.

## How a reader gives way to one writer

The read-only mount never gains write rights. An admitted operator
can ask [storage](../../../user-std/kurafsd/src/rescue/actions.rs) to
prepare one action. A random ticket identifies the server's review.
It cannot activate the plan. A second proof has to match its principal,
connection, disk, installation and root before the review expires.
An export ends the proposal. A change cannot run alongside a copy.

```mermaid
sequenceDiagram
    participant M as Local menu
    participant S as Storage
    participant D as Block driver
    M->>S: Review and first proof
    S-->>M: Effects and ticket
    M->>S: Apply and fresh proof
    S->>S: Retire target readers and revoke approvals
    S->>D: Acquire sole writer
    S->>S: Recheck identity and eligibility
    S->>D: Publish, flush and close
    S->>D: Acquire new reader
    S->>S: Compare with expected state
    S-->>M: Verified or uncertain
```

**Figure 2. A successful transition and the final check.** A refusal
before the first write has no publication to verify. If the reply is
lost, the menu cannot tell which step was reached.

An ordinary writable open could complete unrelated maintenance. The
[narrow recovery path](../../../crates/sumi-kurafs/src/pool/recovery.rs)
retains the ownership checks and omits repairs and automatic releases.
Keep and Discard publish selectors. The former needs a compatible,
consumed trial. A consumed attempt alone says nothing about a successful
login. A failed trial with a missing volume can still be discarded.
K-L2 and K-R2 keep these writes separate from an online boot.

### Why the newest root goes last

Suppose 62 and 64 give Alice administrator access. Only 63 also grants
Carol that access. If the four private account files and home bindings
match at 62 and 64, the endpoints pass the account check. Clearing
64 first could expose 63 after a power cut, restoring a revoked membership.

The [wrapped-ring test](../../../crates/sumi-kurafs/src/pool/recovery/tests.rs)
puts 64 at position zero and 63 at the previous end of the ring.
First reconcile trial selection. Keep the current head while removing
intermediate slots. Flush, inspect both physical rings, then remove the
head copies and flush again. A hidden timed copy can otherwise become
visible once its newer twin disappears. Preserve even the last timed
head until this check succeeds. A cut can leave 64 with less history
or select 62. It must never select 63. This adds a flush boundary and
a ring scan to preserve K1 and K-L3.

A new reader verifies the selected root, surviving history, account
state, installation record and quarantine. A failed verification ends
the session. Restarting from the old plan could apply a decision to a
different disk state. See the [action contract](../../reference/kurafs/independent-recovery.md#source-actions).

## Why publish the replacement before selecting it?

Suppose the default still names a sealed volume, but its service
configuration is unreadable. The recovery programs run from the boot
module. They can still authenticate a current administrator and
inspect the account and service versions. The failed boot says nothing
about whether those records can safely be used by a replacement.

Under K-R1, [the reader](../../../user-std/kurafsd/src/rescue/install.rs)
opens the second bay without write permission. It reads a canonical
manifest from the `install` volume and compares it with a pin supplied
by the boot module. This comparison happens before trusting paths on
the medium. A manifest and files can agree with each other on a disk
from a different build. That disk still fails. On the second password
proof storage compares the media identity, including driver generation
and root digest, and checks all the bytes again. A mismatch stops the
operation. The driver cannot detect every backing image change. A
byte-for-byte clone can supply the same evidence (driver invariant D17).

Consider the [disposable guest](../../superpowers/plans/2026-12-21-sumi-kura-stage7-qualification.md#stage-7e-preserving-reinstall)
with a healthy default at commit 16. The same example applies to the
focused x86_64 and AArch64 runs. These are development checks.
The [engine](../../../crates/sumi-kurafs/src/pool/recovery/reinstall.rs)
constructs the new volume in a private copy-on-write transaction.
It resolves paths from the pinned list and hashes each file again
while copying in windows. K-R2 excludes writable-open cleanup. Space
for metadata and data comes from ordinary allocation with service
reserves intact. The transaction holds the projected writes in memory.
The 64 MiB reservation limit applies to projected writes. Measuring
peak guest memory requires a separate check.

| Last durable boundary | What another boot can find |
| --- | --- |
| New blocks flushed, original root still selected | Commit 16 still describes the installation. Unreferenced blocks do not form a selectable system. |
| New root at 17, selector unchanged | A whole additional sealed volume occupies space. The old default remains selected. |
| Replacement checked by a fresh open and trial armed | The next writable normal start can spend one attempt. A later start uses the previous default unless Keep succeeded. |

A commit per copied file would expose an incomplete system as a
candidate. Publishing just one root prevents this. A different risk
remains if the selector changes before the data has been read back.
The engine first checks the committed files from a new mount and
revalidates the medium before arming. After the writer closes the
service checks the result through another connection. An uncertain
write cannot be resolved from the reply channel alone.

[ReinstallStep](../../../crates/sumi-kurafs/src/pool/recovery/reinstall.rs)
records the last completed check in memory. An error after the first
write attempt reports that step. For example, a failed selector flush
leaves the replacement checked but the trial uncertain. A lost final
reader leaves the writer’s trial readback as the last evidence. Neither
is a success or a restart instruction.

K-L2 distinguishes a consumed attempt from the system actually served.
The volatile boot latch records a served trial. Only then does init
mark the login prompt. This also keeps the same system across storage
service restarts. A failure before a working login can still spend
the attempt. With a broken previous default, the next start can land in
recovery again. Neither case permits automatic promotion. Files changed
during a trial belong to the same homes and service stores on both
systems.

## When is a blank installation visible?

Suppose power fails after writing a system but before creating the first
administrator. If the partition table already points at the pool,
a launcher might refresh a partial system or mistake unfinished data
for an invitation to run setup. The installer needs two distinct
decisions. First it publishes a complete disk. On a later normal start
the account service publishes the first administrator.

### Proving the target

In the [service test](../../../user-std/kurafsd/src/rescue/blank/tests.rs)
the target is 48 MiB, driver generation 7, serial `1234ABCD11112222`.
Its partition table is absent. A disk full of documents with the first
sector erased could give the same report. K-R5 permits a review through
a separate service connection. Only `rescued` passes that connection to
the foreground menu on console 1. The shell gets neither an installation
handle nor a device.

1. With read-only connections, [storage](../../../user-std/kurafsd/src/rescue/blank.rs)
   verifies the pinned installation medium (K-R1) and reads the entire
   target. This example takes 384 windows of 128 KiB per zero check.
   At the block protocol's 64 KiB limit that requires at least 768
   transfers. Any unreadable or nonzero byte ends the review.
2. [`BlankPlan::prepare`](../../../crates/sumi-kurafs/src/pool/recovery/blank.rs)
   runs the actual formatter, allocator, commit and selector updates
   against writes held in memory. It fixes the time, console settings
   and ten distinct identifiers. The 64 MiB staging limit counts
   repeated writes too. The review counts the final distinct bytes.
   BLAKE3 covers each ordered range's offset, length and contents.
   The service retains the plan and digest and drops the readers.
3. The operator checks the full ID and types `INSTALL 1234-ABCD`.
   The service binds the ticket to the original connection and sender.
   Changing the serial to `1234ABCD11112223` would leave the typed
   line unchanged. [`GET_ID`](../../../crates/sumi-proto/src/block.rs)
   checks all 16 digits on the new exclusive connection. A driver
   restart or a size change also invalidates the plan. A launch serial
   cannot reveal every host-side change to the backing file (D17).
4. With the source checked again, `BlankPlan::execute` rebuilds the
   image, compares the digest and repeats the whole zero check under
   exclusion. The connection must still be live and the 120-second
   review valid immediately before the first write. Expiry before
   that point costs time but leaves the target unchanged.

### Publishing the disk

The GUID partition table (GPT) keeps a backup in case the primary
becomes unreadable. Either copy can expose a partition. For 98,304
sectors of 512 bytes, the backup header sits at sector 98,303 and
its 32-sector array starts at 98,271. Rounding down to a whole 4 KiB
block puts the exclusive partition end at 98,264. Sector 2,048 is
the first pool sector. Both arrays carry a [guard](../../reference/kurafs/independent-recovery.md#sumi-kura-v1-partition)
requiring one exact protective master boot record (MBR) at sector zero.

```mermaid
flowchart TD
    Start[Exclusive access and confirmed plan] --> Guard[Pending MBR]
    Guard --> Body[Pool and both GPT arrays]
    Body --> Tables[Both GPT headers]
    Tables --> Published[Final MBR]
    Published --> Verify[Independent reader]
    Guard -->|Cut| Blocked[No usable partition]
    Body -->|Cut| Blocked
    Tables -->|Pending or torn MBR| Blocked
    Published -->|Lost reply| Inspect[Inspect on a new start]
```

**Figure 3. Publication on the primary disk.** Each forward write step
requires a flush and readback. The last sector write can survive even
if the success reply never arrives.

If none of the first write survives, the disk is still empty. A new
review is required. The full pending MBR has `a5` in bytes 0–445. It
keeps the same partition entry and signature as the final sector.
The [engine](../../../crates/sumi-kurafs/src/pool/recovery/blank.rs)
then writes the pool and both entry arrays. It compares all those
bytes and opens the pool read-only by its known bounds to check
the selected sealed system and first-boot contents. Only then does
it write the headers. It compares every projected range again,
including the pending sector in its pending form. Both devices are
revalidated between phases.

At this point both GPTs can pass their checksums. The current
[partition reader](../../../crates/sumi-kurafs/src/gpt.rs) still refuses
the pool, including for host refresh. Checking only the signature
would wrongly admit the pending sector. The final write clears all
446 marker bytes. Only the exact canonical MBR permits discovery.
The guard assumes a launcher that understands it. Withholding headers
until the body verifies also keeps partial contents undiscoverable by
older GPT readers.

The writer checks the published sector and both GPTs, then closes.
A separate reader checks the target identity. `BlankReceipt::verify`
rereads the physical ranges, checks the digest and verifies the open
pool again. Failure after any write attempt means the outcome is
uncertain. The [cut test](../../../crates/sumi-kurafs/src/pool/recovery/blank/tests.rs)
distinguishes an unchanged disk, an unusable partial installation
and a byte-identical complete image. None of these carries permission
to resume (K-R2).

### Publishing the first administrator

The new pool selects `sys` immediately. It has no previous default,
trial, account files or provisioning boundary. The fresh flag lives
outside the rewindable trees (K-L1). The pinned desktop bundle supplies
a separate writable copy in `applications`. Account creation never
repopulates it (K-R6).

Exclusive access prevents competing clients. A write-protected device
can still grant it. On a normal start [`open_disk_pool`](../../../user-std/kurafsd/src/mount.rs)
therefore applies `BlkDisk::mount_mode` before replaying maintenance
or opening the pool. Device write protection forces a read-only open.
A fresh installation then cannot enter setup or complete provisioning.

On a normal writable start, [`Setup::begin`](../../../user-std/accountd/src/setup.rs)
reserves one creation slot. A second console cannot race another user
into it. The [account store](../../../user-std/accountd/src/store.rs)
stages four files and marks the save with `new.ready`. Before the
marker, a cut can leave only disposable staged files. With the marker,
startup must find each staged or renamed file before finishing the
renames. If either spelling is available for every file, startup can
recover the saved record. If both are missing for even one file, it
preserves the marker and refuses setup.

A saved administrator with no provisioning boundary needs completion
from that record. Only after the record and provisioning are durable
can login start (K-R7). Thus the original power cut can leave a
published system still awaiting setup. Once the administrator is
saved, restarting cannot create another one.

## What survives a restart during export?

Suppose the operator exported `notes.txt` before a rewind. The file
contained three bytes, `old`. Another edit reaches the same commit
number with three bytes, `new`. File size, path, object number and
modification time can all agree. Skipping the file on that evidence
would lose the second version from the export.

An export needs answers to three separate questions.

1. **May this operator read the file now?** The
   [source walk](../../../crates/sumi-kurafs-serve/src/export/source.rs)
   checks the path from the volume root, including the ancestors above
   the chosen directory. A public walk requires access for everyone.
   For a private walk, `Selection::for_owner` checks the current user's
   home volume identity and owner permissions. Links cannot redirect
   the walk. Skips must not reveal inaccessible names. The
   [menu](../../../user-std/rescue/src/export.rs) asks for the owner's
   password separately for selection and copying. Administrative
   access to a list of roots grants neither permission (D19).
2. **May the service use this disk?** Storage inspects the destination
   read-only. The operator confirms the disk and access mode before
   storage admits it. Opening a Kura export pool for writing can
   finish earlier cleanup on that disk. Cancelling later cannot undo
   that work. A dirty FAT32 disk with agreeing allocation tables permits
   only a read-only check. Disagreement blocks even that check (K-E1).
3. **Which copies did the operator approve?** The
   [service](../../../user-std/kurafsd/src/export/wire.rs) holds the job,
   destination and prepared plan. The
   [protocol](../../../crates/sumi-proto/src/kura/rescue/export.rs)
   separates `Select` from `Run`. The latter names the reviewed plan on
   the same connection. Private FAT32 copies require a separate
   acknowledgement because anyone holding the disk can read the files.
   `Poll` and `Cancel` refer to that run. Cancellation stops new work.
   A staged batch can still finish safely before the disk closes.

### Two lifetimes for disk identity

The [session guard](../../../crates/sumi-kurafs-serve/src/export/session.rs)
binds a live digest to this connection. The digest includes the
driver's media generation when available. The guard checks again at
Run, even if a closed export needs no new writes. Otherwise the file
list in memory could supply a success report after a swap during review.
Both [Kura](../../../crates/sumi-kurafs/src/pool.rs) and
[FAT32](../../../crates/sumi-fat/src/volume.rs) pass this request to
the underlying device, bypassing cached filesystem data. The guard
also checks the first read after a flush and the start of every write
phase. A read check leaves the next write check in force. A detected
change ends the session (K-E3, D17).

Across boots, a different generation can describe the same disk.
The [stable digest](../../../crates/sumi-kurafs-serve/src/export/admit.rs)
uses the device node, size, layout, volume range, format and identity
sectors, including the Kura pool label for Kura media. It also binds
the Kura export volume UUID. It omits the live generation. This helps
locate earlier work after a new admission. A sector-for-sector clone
can have the same digest, so this value grants no access.

### Following the three bytes

The [two-root test](../../../crates/sumi-kurafs-serve/tests/export/kura.rs)
`recovery_repeated_commit_numbers_keep_both_versions_and_a_fresh_copy`
builds two Kura images and exports to one simulated FAT32 disk.

| Request | Evidence at planning time | Result below `Recovered` |
|---|---|---|
| First root, owner 1000 | No previous record | `notes.txt` contains `old` |
| Same commit number, different slot digest | Different job, name already occupied | `notes (2).txt` contains `new` |
| Repeat the second request | Current source and published copy match | Both files stay in place |
| Request a fresh copy | A new attempt identifier | `notes (3).txt` contains `new` |

[`resume_id`](../../../crates/sumi-kurafs-serve/src/export/resume.rs)
binds the pool and installation, full root, owner and home scope,
source directory, ordered selection and options, stable destination
and target path. Order matters because the first file can take a name
that the next file must change. The first four bytes of the ID locate
a job folder. The [version 2 record](../../../crates/sumi-kurafs-serve/src/export/record.rs)
holds the full 16-byte ID, generation and per-file evidence. Version 1
lacks that binding. Recovery gives an old or ambiguous record no credit.
These records on the second disk are the only durable progress state.

| A cut interrupts the [writer](../../../crates/sumi-kurafs-serve/src/export/run.rs) | What a new session can establish |
|---|---|
| Writing or verifying a temporary file | A staging name alone earns no credit. |
| Flushing a new record before renaming | A torn record fails its checksum. A valid record can name a file whose final name is still missing. |
| Moving a partial pair | A lone damage report or partial copy cannot establish the pair. |
| Flushing or checking the published names | The interrupted run cannot claim success. A later run checks the published files against the authorized source again. |

[`prepare_verified`](../../../crates/sumi-kurafs-serve/src/export/plan.rs)
compares the current source with the record and rereads the final
name, length, contents and required attributes (K-E2, K-E4). Kura
preserves numeric ownership, mode and exact modification time. FAT32
keeps local modification time in two-second steps and drops ownership
and mode. With explicit best effort, unreadable ranges become zeros
in a `.partial` file. Holes can also read as zeros. The service
reconstructs the `.damage.txt` map and verifies both artifacts as a
pair. Neither earns credit as a complete file.

The [preview](../../../user-std/kurafsd/src/export/wire/damage.rs)
uses a single 64 KiB buffer to read files still pending, before starting
the 120-second review period. Its sample of ranges is bounded. The
worker rechecks the source and computes a complete map during copying.
A map beyond 8,192 merged ranges and damaged units combined causes
that file to stop. Neither publication nor resume can use a truncated
map. Each other file has a separate budget.

Comparing a readable file of length *n* requires reading *n* payload
bytes from each disk even when no new copy is needed. This is a
derived cost. A checksum on removable media can detect damage, but
any writer can produce a matching checksum. An earlier record therefore
cannot authorize deletion. Interrupted staging files and earlier
records can continue taking space. See the
[host checks](../../engineering/kurafs/independent-recovery.md#verify-a-resumed-export-on-the-host)
for the forged reservation, zero-filled ranges and failed final read.

### Why a large destination can stop planning

Even a single source file can land in a directory with thousands of
names. Returning only the first page could make a name on a later
page look free. Recovery refuses the whole plan if it cannot check
the names within the service limits.

- A directory may have up to 16,384 visible entries. The
  [Kura destination](../../../crates/sumi-kurafs-serve/src/export/kura.rs)
  checks each new page before keeping its entries. A FAT32 lookup
  builds an index for the whole directory, even for one name. The
  [FAT32 reader](../../../crates/sumi-fat/src/dir.rs) counts visible
  entries in the raw directory before building the index. The format
  already bounds those raw bytes to 2 MiB.
- Across one plan, listings can visit 32,768 entries. Looking again
  for possible copies under short names spends more of that allowance.
  The planner separately charges up to 2 MiB for names and paths.
  Each component costs its UTF-8 length plus 48 bytes for the string
  header and spare capacity on these targets. This includes aliases,
  retained directory paths and repeated prefixes. These are accounting
  rules, so allocator usage can differ.
- Consider a FAT32 folder with a long name and a short alias. Both
  spellings are taken. Two paths using those different spellings
  could resolve to the same file. Before giving credit the planner
  checks the stored name of each parent and the file itself.

The service also bounds each completion record to 4 MiB, 8,192
entries and 65,536 combined source and destination path components.
These limits affect recovery planning and records. They leave the
ordinary filesystem format limits in place.

## Cost and interruption of a protected read

The single pending request limits concurrent protected work. The
combined private input is capped at 16 MiB. A short name can take
more memory as an owned string than it occupies in the group file.
Recovery therefore counts memberships before allocating member strings.
With 4,096 accounts and 16 groups per account, at most 65,536 listed
memberships can describe real users within the group limit. The count
includes explicitly listed primary groups and names without an account.
Passing this size check alone cannot establish that the record is valid.

The hard approval lifetime
is 120 seconds on the monotonic clock, including verification and
consumption. Once the password has arrived, storage waits at most ten
seconds for the verifier within that lifetime. These are implementation
bounds. They give no estimate of typical latency. A second prompt costs
another password check and fresh media reads, which prevents one
approval from covering a different target.

A power cut before the verdict loses the private reply channel. A cut
after approval loses the in-memory permission. A cut after dispatch
can lose the reply. None of these steps publishes a new root. On the
next boot, start with fresh admission. The fixed source device's generation
alone cannot reveal a swap (D17). The live identity checks cannot
distinguish a replacement carrying an identical disk image. This is a
limit of recovery on an unencrypted disk.

Return to commit 3 in the first example. It still provides evidence
about some readable files. It cannot establish who may inspect protected
information today. See the [storage invariants](../../invariants.md#16-kura-phase-10),
[one-operation design](../../superpowers/specs/2026-12-21-sumi-kura-stage7-grants.md)
and [regression guide](../../contributing/kurafs/independent-recovery.md)
for the checks that enforce this distinction.
