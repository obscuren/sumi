---
title: Recovery commands and permissions
description: Shell commands, export options, preserving reinstall, trial decisions, rewind and authorization on the independent recovery console.
audience: reference
subsystem: kurafs
topic: independent-recovery
status: current
order: 50
verified_at: "34957891612a70ab9ec14331ab8e5995664ee88a"
sources:
  - crates/sumi-install/src/lib.rs
  - crates/sumi-proto/src/screen/login.rs
  - crates/sumi-proto/src/storage/latch.rs
  - xtask/src/main.rs
  - xtask/src/install.rs
  - xtask/src/qemu.rs
  - xtask/src/kura.rs
  - xtask/src/kura/refresh_tests.rs
  - xtask/src/kura/system_tests.rs
  - user-std/kurafsd/src/rescue/install.rs
  - crates/sumi-kurafs/src/pool/recovery/reinstall.rs
  - crates/sumi-kurafs/src/pool/recovery/reinstall/tests.rs
  - crates/sumi-proto/src/kura/tests/system.rs
  - user-std/tools/src/bin/kura/system.rs
  - user-std/tools/src/bin/kura/system/tests.rs
  - crates/sumi-kurafs-serve/src/management/maintenance/system.rs
  - crates/sumi-kurafs-serve/src/management/maintenance/tests/system.rs
  - user-std/kurafsd/src/rewind_view.rs
  - user-std/accountd/src/store.rs
  - crates/sumi-proto/src/kura/system.rs
  - crates/sumi-kurafs/src/pool/recovery.rs
  - crates/sumi-kurafs/src/pool/recovery/tests.rs
  - crates/sumi-kurafs/src/pool/compat/data.rs
  - crates/sumi-kurafs/src/pool/compat/data/desktop.rs
  - crates/sumi-kurafs/src/format/system.rs
  - crates/sumi-proto/src/kura/rescue/action.rs
  - user-std/kurafsd/src/rescue/actions.rs
  - user-std/kurafsd/src/rescue/tests/source.rs
  - crates/sumi-rescue/src/menu.rs
  - user-std/rescue/src/change.rs
  - user-std/rescue/src/change/tests.rs
  - crates/sumi-proto/src/header.rs
  - crates/sumi-proto/src/lib.rs
  - crates/sumi-kurafs/src/pool/compat.rs
  - crates/sumi-kurafs/src/pool/compat/tests.rs
  - crates/sumi-kurafs-serve/src/export/damage.rs
  - crates/sumi-kurafs-serve/src/export/record.rs
  - crates/sumi-kurafs-serve/src/export/dest.rs
  - crates/sumi-fat/src/volume.rs
  - user-std/kurafsd/src/export/wire/damage.rs
  - user-std/tools/src/bin/kura.rs
  - user-std/tools/src/bin/kura/online.rs
  - user-std/tools/src/bin/kura/maintenance.rs
  - user-std/rescue/src/lib.rs
  - user-std/rescue/src/main.rs
  - user-std/rescue/src/export.rs
  - user-std/rescue/src/export/screens.rs
  - user-std/rescue/src/export/tests.rs
  - user-std/rescue/src/proof.rs
  - user-std/rescue/src/proof/tests.rs
  - user-std/rescue/src/link.rs
  - user-std/accountd/src/check.rs
  - user-std/accountd/src/recovery.rs
  - user-std/accountd/src/recovery/tests.rs
  - user-std/kurafsd/src/rescue.rs
  - user-std/kurafsd/src/rescue/authority.rs
  - user-std/kurafsd/src/rescue/authority/tests.rs
  - user-std/kurafsd/src/rescue/inputs.rs
  - user-std/kurafsd/src/rescue/password/
  - user-std/kurafsd/src/rescue/password.rs
  - user-std/kurafsd/src/rescue/copying.rs
  - user-std/kurafsd/src/rescue/copying/worker.rs
  - user-std/kurafsd/src/rescue/tests/owner_tests.rs
  - user-std/kurafsd/src/rescue/tests/copying.rs
  - user-std/kurafsd/src/export/wire.rs
  - crates/sumi-accounts/src/files.rs
  - crates/sumi-accounts/src/lib.rs
  - crates/sumi-rescue/src/action.rs
  - crates/sumi-proto/src/rescue/password.rs
  - crates/sumi-proto/src/kura/rescue.rs
  - crates/sumi-proto/src/kura/rescue/export.rs
  - crates/sumi-proto/src/kura/tests/rescue.rs
  - crates/sumi-kurafs-serve/src/export.rs
  - crates/sumi-kurafs-serve/src/export/admit.rs
  - crates/sumi-kurafs-serve/src/export/fat.rs
  - crates/sumi-kurafs-serve/src/export/kura.rs
  - crates/sumi-kurafs-serve/src/export/session.rs
  - crates/sumi-kurafs-serve/src/export/source.rs
  - crates/sumi-kurafs-serve/src/export/resume.rs
  - crates/sumi-kurafs-serve/src/export/plan.rs
  - crates/sumi-kurafs-serve/src/export/run.rs
  - crates/sumi-kurafs-serve/tests/export/pool.rs
  - crates/sumi-kurafs-serve/tests/export/files.rs
  - crates/sumi-kurafs-serve/src/management/maintenance/check.rs
  - crates/sumi-kurafs-serve/src/management/maintenance/tests/rescue.rs
  - user/conf/policy.conf
  - docs/superpowers/specs/2026-12-21-sumi-kura-stage7-design.md
---

# Recovery commands and permissions

This reference covers the Sumi 0.1.0 development build, KuraFS Stage 7E,
on x86_64 and AArch64. The independent recovery console mounts a
supported revision 6 source pool read-only. Only the separate export
disk can receive copies. A confirmed [source action](#source-actions)
retires the mount before the storage service requests exclusive access.
[Decisions D01–D03, D05–D08, D15, D17, D19, D26 and D29–D32](../../superpowers/specs/2026-12-21-sumi-kura-stage7-design.md#owner-decisions)
govern these operations. Normal online [maintenance](../../kura.md)
keeps its existing approval rules.

## Commands at the recovery shell

| Invocation | Permission | Successful result |
|---|---|---|
| `kura status` | Public | Pool state and read-only warning. |
| `kura check` | Public | Completion with findings or completion without detected damage. Neither result repairs data. |
| `kura status --details` | Fresh administrator password | One report of the current commit, coverage and maintenance evidence. |

The default for `status` is public. Omit file or volume arguments.
The recovery shell has no `kura` export command. Use the menu for copies.
Output is human-readable.
Success exits with status 0. A completed check with findings can also
exit successfully. A failed operation exits with status 1. Invalid
command syntax exits with status 2.
An interrupted check gives no assurance of coverage. A closed connection
ends its scan. Scans may record findings in memory until the mount ends.

## Protected reads

**Inspect health** requests a report. **Rewind the pool** lists earlier
states. Selecting an eligible state requests a review, or just a preview
if rewind is disabled. Applying a change is a separate operation.
Each request requires both a current password and the boot policy's
`kura.maintenance` permission, assigned to the `admin` group in
the shipped policy. Neither the group name alone nor a previous success
suffices. Administrator access cannot open another person's private files.

**My files (owner password)** requires the current owner's password
for the selection and again to start a copy. Both requests use the same account name.
Each approval authorizes just one operation. It grants no shell access
to the home. A check of earlier private copies needs only the first proof.

For either proof, the account must have a primary group and a user
ID of at least 1,000, excluding `nobody` (65,534). System accounts,
including `root`, cannot authorize recovery.

The foreground terminal hides the account name and password. Names
match `[a-z_][a-z0-9_-]{0,31}` and take 1–32 bytes. Passwords take
1–256 bytes. Escape cancels. The service allows 120 seconds to collect,
verify and spend each proof, with at most ten seconds for the verifier
within that period. Scanning the approved selection can take longer.

The account service checks the settled `passwd`, `group`, `hashes` and
`retired` files at the current, provisioned root. An uncertain root,
pending save, unreadable record, unavailable verifier, rejected password
or insufficient rights leaves the action locked. Public operations
remain available on a readable pool. There is no password reset or
alternate credential here.

## Source actions

The local menu requires an admitted installation. The public tree and
shell have no operation for these changes. Require the current
administrator's credentials to list retained roots, to review one
decision and again to apply the reviewed decision.

| Decision | Required state | Verified effect |
| --- | --- | --- |
| Reinstall Sumi | Provisioned pool with a distinct sealed default, no unresolved trial, matching installation disk, compatible records and staging room. | Add a sealed volume and arm it for one boot. Leave the default unchanged. |
| Keep | Consumed, present, compatible trial | Trial becomes the default. Old default retained. |
| Discard | Armed or consumed selector, usable default | Clear the trial. A missing trial volume is allowed. |
| Rewind | Eligible retained root identified by commit and full digest. Type the exact `REWIND XXXX-XXXX` shown in the review. | Select the target and discard newer history. Disarm a pending trial. Clear a consumed trial if its system is absent at the target. |

**Rewind can destroy later work for every user.** A copy abandons
the review. Require unchanged private `passwd`, `group`, `hashes` and
`retired` bytes and matching home identities and ownership. If public
account copies exist they must agree with the private record. Login
history may change. Missing evidence, unresolved account or home changes,
a purge crossing, a missing default or a pre-provisioning target blocks
application. Guard, disk, partition, installation, root and retained
history must still agree under exclusive access.

The [sealed system manifest](../../../crates/sumi-kurafs/src/format/system.rs)
at `/sys/etc/system` uses `sumi system manifest 2` and adds a sixth line
`data 00000001` including its final newline. Reinstall, Try, trial startup and Keep
check architecture, format, features and this data version. Unknown or
missing declarations disqualify a candidate. Existing defaults retain
their boot path. Pool format revision 6 is unchanged. The system check
result `Data` has value 9. The online `kura system` report describes
it as “the stored accounts or service data may be incompatible”.

Version 1 accepts settled account storage and known desktop service
layouts. The [desktop validator](../../../crates/sumi-kurafs/src/pool/compat/data/desktop.rs)
checks versioned records, including registry references, grant fields,
handler keys and window placements. The traversal limit is 65,536
entries per service store. Application file contents stay opaque.
An unknown service layout fails the check. No migration runs.

### Installation media and selection

`cargo xtask run --recovery --install-media [--console] [--arch x86_64|aarch64]`
creates an owner-only `install.img` in a fresh boot directory and
attaches it read-only as `/dev/blk1`. It prints the path. Pass both
switches directly to `run`. The existing system stays on `/dev/blk0`.
The host skips system refresh for this launch. For prerequisites see
[the administrator procedure](../../administration/kurafs/independent-recovery.md#reinstall-from-the-running-build).

K-R1 uses the [version 1 media format](../../../crates/sumi-install/src/lib.rs).
The raw Kura pool holds a single file volume `install`. The boot module's
`/boot/etc/install.pin` fixes the architecture and digest of `manifest`.
The canonical manifest allows up to 4 MiB and 16,384 entries. Each
relative path names a regular file below `sys/`. Paths, sizes, modes and
digests come from the pinned manifest. The entry for `etc/system`
supplies the version check above. The manifest is committed last.
A valid pool checksum or a digest on the medium cannot substitute for
the pin. The service rechecks the medium at Apply and during staging.

A complete transaction must fit the normal allocation policy, including
reserves. The [staging bound](../../../crates/sumi-kurafs/src/pool/recovery/reinstall.rs)
is 64 MiB **including** data pages, duplicated metadata and commit room.
This limit is not a promise that a 64 MiB payload fits. The service
uses 128 KiB copy windows. A successful operation publishes one new
root, rereads the sealed volume and arms one trial. A lost reply or
interruption can leave unselected data occupying space. No automated
cleanup, fallback installation, format or deletion is authorized.

The internal 32-byte [boot latch](../../../crates/sumi-proto/src/storage/latch.rs)
stores a served trial as `03 a5`, fourteen zero bytes and the 16-byte
UUID. Only a served trial requests a login notice. The private graphical
login channel uses `TrialReady` (kind 21, serial zero, no handles or
credentials). Neither signal establishes a successful login.

### ACTION

[Ordinal 0x112C](../../../crates/sumi-proto/src/kura/rescue/action.rs)
uses the existing 16-byte header. Use `BEGIN_READ` with the exact request,
then transfer one password receiver with a fresh transaction ID.
Replies transfer no handles. All tags are single bytes. Integers and
two-byte byte lengths are little endian. Requests fit in 57 bytes.

| Request tag | Body after tag |
| --- | --- |
| 1 Keep, 2 Discard | Empty |
| 3 Rewind | Nonzero 64-bit commit and nonzero 32-byte root digest |
| 4 Apply | Nonzero 16-byte ticket and length-prefixed phrase. Empty for trial control or reinstall. Rewind uses 16 ASCII bytes with uppercase hexadecimal digits. |
| 5 Reinstall | Empty. The service resolves the target and checks the second disk. |

Review returns tag 1, ticket and length-prefixed phrase. Tags 2, 3 and
4 mean Refused, Verified and Uncertain. Every reply body ends in a
length-prefixed, nonempty UTF-8 message of at most 16,384 bytes.
Only line feed is allowed among control characters. The largest encoded
reply (`ACTION_MAX`) is a 16,437-byte rewind Review, including the header
and the 16-byte phrase. Trial control and reinstall Reviews have no phrase and fit in
16,421 bytes. A matched bare `AccessDenied` indicates a locked request
before execution.

The ticket expires after 120 seconds and requires the original
connection, principal and source. Both the review and the second proof
must remain valid through admission to the first write. `Verified`
requires a new read-only open after the writer closes. An uncertain
or missing Apply reply requires a new inspection. Do not retry.
For a reinstall, an Uncertain reply names the last completed check
in its human-readable text. In order, these are inputs, staged blocks,
commit, replacement and trial record. The last of these is still the
writer’s observation. There is no persisted progress field. A lost reply
provides no such evidence. After retirement use **Look for disks again**
or restart.

## Recover files to another disk

**Warning.** File paths and results are visible on screen. Opening a
Kura destination can finish earlier cleanup on it. Later cancellation
cannot undo that work. Anyone holding a FAT32 disk can read the copies.

The menu accepts one [prepared second disk](../../administration/kurafs/independent-recovery.md#prepare-a-second-disk)
at `/dev/blk1`. A detected media change invalidates consent. The
driver cannot detect every replacement of the backing image. Never
swap images while the system is running.

### Source and destination fields

| Field | Accepted value | Effect |
|---|---|---|
| **Public folder** (default) | A directory below `/pool`, such as `/pool/etc` | Select readable files within the directory. Everyone and the opener must have the required access. |
| **My files** | One login and a relative file or directory path such as `Documents/note` | An empty path selects the whole home. The current record must uniquely map the login to `/home/LOGIN`. Its live volume must belong to this user and have no pending removal. |
| **Folder on the second disk** | A relative directory such as `Saved` | An empty field selects the top folder. A file keeps its basename. A directory contributes its contents, relative to that directory. |

Use UTF-8 paths separated by `/`. Empty components, `.`, `..` and control
characters are invalid. The menu accepts up to 1,024 bytes per input
field. The login, home-relative source and destination together can
take at most 1,000 bytes. A public source travels as an open directory
and does not count toward that sum. A prompt must fit on screen.

The walk checks search permission on each ancestor, read and search
permission on directories it lists, and read permission on files. For
private selection the account must own the objects too. It excludes
service storage, symbolic links and saved versions. It counts skipped
entries without displaying inaccessible names.

The home-relative path has at most 64 components. A component named
`.versions` is invalid here. The walk skips
directories over 64 levels below its start. It refuses the whole
selection above 8,192 visited entries or 1 MiB of cumulative path cost.
Each visited path counts all its component bytes plus 48 bytes per
component on these targets, including repeated ancestors. Choose a
smaller folder if the selection exceeds either limit.

For the destination the service allows up to 16,384 entries in one
directory, 32,768 entries across listings including repeated scans,
and 2 MiB of cumulative name and path charges. A name or component
costs its bytes plus 48, including aliases. A plan beyond the budget
stops. Choose a smaller folder or a different disk. A recovery record
can contain at most 4 MiB, 8,192 entries and 65,536 path components.
A record over those limits earns no credit.

For each file the worker and resume check can track 8,192 details in
total. Each merged verified, unreadable or sparse range and each distinct
damaged extent uses one detail. Beyond this limit the file is unfinished.
No incomplete map or partial pair is accepted. Even a healthy file with
many sparse ranges can exceed the limit. Other files can still be saved.

### Copy options

| Key | Default | When enabled |
|---|---|---|
| **F** | Resume only an exact match and verify earlier copies. | Start fresh and leave earlier files in place. |
| **B** | Leave files with unreadable bytes unfinished. | Write `NAME.partial` with unreadable ranges filled with zeros and a separate `NAME.damage.txt` report. The pair counts only after both verify. |
| **S** | Number conflicting names. | Skip conflicts. Neither choice overwrites unrelated files. |

Resume matches the source pool, installation, commit and root digest,
account and home when applicable, selected objects, paths and attributes,
destination identity, target and options. A record alone cannot prove
completion. Recovery rechecks the published copy against the source.
Unmatched work starts a separate export. **F** gives a one-off copy its
own identity. The next normal attempt resumes only the matching normal
job. Previous records and interrupted staging files remain in place.

Before the plan appears, the service reads pending files synchronously
in chunks of at most 64 KiB. It counts incomplete reads and distinguishes
sparse holes from unreadable bytes. The preview can show up to six
example ranges, with an exclusive end offset. Copying can find further
damage. A private Kura job creates new folders with mode 0700 and
records with mode 0600 under the home root's owner and group.
Public jobs use the recovery account for these objects.

### Destination and copy confirmations

Both screens start on **Cancel**. The first confirms one inspected disk
and access mode. The second confirms the reviewed selection. **J** and
**K** scroll the plan. **Space** toggles the required acknowledgement for
private FAT32 copies and resets the choice to **Cancel**. It never starts
the copy. Use the arrows and Enter to choose **Copy files**.

| Destination | Result |
|---|---|
| Kura pool occupying the disk or a sole GPT partition | Requires a dedicated pool with one live file volume named `export` and no system, trial or provisioning state. Preserves representable owners, modes and modification times. |
| One clean supported FAT32 volume occupying the disk, a primary MBR partition or a GPT basic data partition | Drops owners and modes. Modification times use two-second steps. Maximum file size is 4 GiB minus one byte. |
| FAT32 with agreeing tables but marked dirty or recording disk errors | **Check earlier copies** only. The fresh option is ignored. No writes or copy confirmation. |
| Disagreeing FATs, ambiguous layout, installation media or source disk | Refused. No admission. |

Consent to open the destination expires after 120 seconds. Once the
review is ready, the service allows 120 seconds to start the copy,
including the second owner proof. The running menu polls about every
100 ms. The session expires after 120 seconds without a progress request.
These limits do not set a maximum copy duration.

Escape during copying requests a safe stop. Wait for the final report.
**Verified** and **Partial** include rechecked earlier copies. **Skipped**
counts entries excluded during selection. **Refused** counts rejected
files such as name collisions with **S** enabled. **Unfinished** includes
files left out due to unreadable bytes and copies that failed verification.
`Copy finished.` can appear with a nonzero **Unfinished** count.
The report can omit individual names to fit. A lost reply leaves
the result unknown. Inspect the disk again before another attempt.
See the [operator procedure](../../administration/kurafs/independent-recovery.md#oversee-a-copy).

## Compatibility and results

The version 1 messages below are internal to the boot services. They
provide no supported SDK or scripting interface. A public check exposes
only progress, the final verdict and a nonzero 64-bit continuation
token while incomplete. It returns zero for
the revision. A token alone cannot resume a check from another connection.

### BEGIN_READ and password verification

The [password protocol](../../../crates/sumi-proto/src/rescue/password.rs)
uses `BEGIN_READ` (`0x1922`) with a nonzero transaction ID and no handles.
Its body contains a little-endian 32-bit byte length and the exact
protected question. The embedded question has transaction ID zero and
occupies at most 1,024 bytes including its header. The complete request
fits in 1,044 bytes. Only a matching header-only success reply permits
a prompt. Repeat the embedded question with a nonzero transaction ID
and one password receiver. Only the private channel
carries the password. Storage checks the same caller and connection
and rechecks the installation and root before acting.

| Private message pair | Request size | Positive reply |
|---|---|---|
| `VERIFY_READ` (`0x1923`) and `VERDICT` (`0x1924`) | 72 bytes | One administrator UID |
| `VERIFY_OWNER` (`0x1925`) and `OWNER_VERDICT` (`0x1926`) | 74–105 bytes including the login | One owner UID |

These private requests and replies use transaction ID zero. Each request
starts with seven little-endian 64-bit fields in order. The first three
are the sender's process ID, application ID and exclusive deadline in
monotonic nanoseconds. The last four are byte lengths for `passwd`,
`group`, `hashes` and `retired`, respectively. `VERIFY_OWNER` appends a
one-byte length and the 1–32 login bytes.

Both requests transfer the read-only account data, password receiver and
dedicated reply endpoint. The four account files together may occupy
at most 16 MiB. The recovery verifier and trial compatibility check
allow at most 65,536 listed memberships across the group file. An
explicit listing in the primary group counts toward that limit, as
does a listed name with no account. The ordinary limits are 4,096 users,
4,096 groups, 1,024 members per group and 16 groups per user including
the primary group.
Replies are 20 bytes including a 32-bit UID
and carry no handles. The verdicts are not interchangeable. Refusal
closes the private reply channel. The caller receives a generic denial.

### EXPORT

The [export protocol](../../../crates/sumi-proto/src/kura/rescue/export.rs)
uses ordinal `0x112B` on one tree connection. Sizes include the 16-byte
header. Integers are little-endian. Each body starts with a one-byte
tag. Replies carry no handles.

| Request tag | Size in bytes | Fields and effect |
|---|---|---|
| 1 `Inspect` | 17 | Read a candidate. The short alias is for display only. |
| 2 `Admit` | 50 | Echo the 32-byte digest and one-byte access mode, 1 for Write or 2 for Check. |
| 3 `Plan` | Up to 1,044 | Legacy public preview. One flags byte, then a 16-bit byte length and up to 1,024 target bytes. Its `Planned` answer cannot start a copy. |
| 4 `End` | 17 | Release the session. |
| 5 `Select` | Up to 1,024 | One flags byte, then login, home-relative source and target. Each string starts with a 16-bit byte length. Public selection uses an empty login and source. |
| 6 `Run` | 34 | The nonzero 16-byte review token and a boolean. Set it only for an acknowledged private FAT32 copy. |
| 7 `Poll` | 33 | The same token. Read progress or the final report. |
| 8 `Cancel` | 33 | The same token. Request a safe stop and continue polling. |

`Plan` and `Select` use bits 0 and 1 for best effort and skipping
collisions. Only `Select` allows bit 2 for a fresh copy. Other bits
must be zero. Private `Select` and `Run` each require the password
exchange above. All other requests carry no handles. A review of a
check-only or damaged disk cannot start a worker. For a writable plan,
`Run` consumes the review before starting a worker. A token grants no
rights on another connection or after a restart.

Reply tags are `Candidate` (1), `NoDisk` (2), `Refused` (3), `Admitted` (4),
`Planned` (5), `Ended` (6), `Review` (7) and `Progress` (8).
`Review` includes the token and a plan. The `private` count records
entries excluded by access checks. The `skipped` count covers other
omissions. `Progress` carries a completion boolean and text. A true
value means the report is final, even if some files failed. Plan and
progress text are each limited to 16,384 UTF-8 bytes. The entire
reply is limited to 16,511 bytes.

`NoDisk` means there is no second disk. A `Refused` reply identifies
the cause. `Disk` rejects the device, `Changed` requires new consent,
`Busy` indicates another session, `Order` indicates a missing or
repeated step, `Stale` invalidates the session, `Source` rejects the
selection and `Stopped` reports a planning or startup failure.
Unknown tags, stale replies, extra handles and malformed data cannot
authorize a request. Never fall back to a legacy plan after failure.

Rescanning ends the session and invalidates outstanding requests.
The source stays read-only. No format upgrade is involved. See the
[operator procedure](../../administration/kurafs/independent-recovery.md)
and [KuraFS topics](../../subsystems/kurafs/README.md).
