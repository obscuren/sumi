---
title: Inspect a KuraFS pool from recovery
description: Inspect a guest disk, oversee exports and authorize reinstall, trial decisions and whole-pool rewind.
audience: administration
subsystem: kurafs
topic: independent-recovery
status: current
order: 50
verified_at: "6c5852337340d6c2672585e664e4750476802dd0"
sources:
  - xtask/src/accounts.rs
  - xtask/src/kura/recipe_tests.rs
  - user-std/kurafsd/src/rescue/blank.rs
  - user-std/rescue/src/blank.rs
  - crates/sumi-kurafs/src/pool/recovery/blank.rs
  - user-std/accountd/src/setup.rs
  - user-std/accountd/src/store.rs
  - xtask/src/install.rs
  - xtask/src/image.rs
  - user-std/kurafsd/src/export.rs
  - user-std/kurafsd/src/rescue/install.rs
  - crates/sumi-kurafs/src/pool/recovery/reinstall.rs
  - user-std/logind/src/dialogue.rs
  - user-std/dispd/src/login.rs
  - crates/sumi-rescue/src/menu.rs
  - user-std/rescue/src/change.rs
  - user-std/rescue/src/change/tests.rs
  - crates/sumi-kurafs/src/pool/recovery.rs
  - crates/sumi-kurafs/src/pool/recovery/tests.rs
  - crates/sumi-kurafs/src/pool/compat/data.rs
  - crates/sumi-kurafs/src/pool/compat/data/desktop.rs
  - crates/sumi-kurafs/src/format/system.rs
  - user-std/kurafsd/src/rescue/actions.rs
  - user-std/kurafsd/src/rescue/tests/source.rs
  - crates/sumi-kurafs/src/gpt.rs
  - user-std/kurafsd/src/serve.rs
  - user-std/kurafsd/src/export/wire/damage.rs
  - crates/sumi-kurafs-serve/src/export/plan.rs
  - docs/kura.md
  - docs/invariants.md
  - xtask/src/main.rs
  - xtask/src/qemu.rs
  - crates/sumi-config/src/tests.rs
  - crates/sumi-kurafs-serve/src/export/fat.rs
  - crates/sumi-kurafs-serve/src/export/kura.rs
  - user-std/kurafsd/src/rescue/password/owner.rs
  - xtask/src/arm_boot.rs
  - xtask/src/kura.rs
  - xtask/src/kura_boot.rs
  - user/conf/policy.conf
  - user/conf/rescue.conf
  - user/init/src/boot.rs
  - user-std/accountd/src/recovery.rs
  - user-std/kurafsd/src/rescue/password/guest.rs
  - user-std/kurafsd/src/rescue/inputs.rs
  - user-std/kurafsd/src/rescue/tests.rs
  - user-std/rescue/src/main.rs
  - user-std/rescue/src/export.rs
  - user-std/rescue/src/export/screens.rs
  - user-std/rescue/src/export/tests.rs
  - user-std/rescue/src/proof/tests.rs
  - user-std/kurafsd/src/rescue/copying.rs
  - user-std/kurafsd/src/rescue/copying/worker.rs
  - user-std/kurafsd/src/rescue/tests/copying.rs
  - user-std/kurafsd/src/export/wire.rs
  - crates/sumi-proto/src/kura/rescue/export.rs
  - crates/sumi-kurafs-serve/src/export/admit.rs
  - crates/sumi-kurafs-serve/src/export/source.rs
  - crates/sumi-kurafs-serve/src/export/resume.rs
  - user-std/rescue/src/lib.rs
  - user-std/rescue/src/proof.rs
  - user-std/tools/src/bin/kura/online.rs
  - crates/sumi-proto/src/rescue/password.rs
  - crates/sumi-kurafs/src/pool/rewind.rs
  - crates/sumi-kurafs/src/pool/rewind/tests.rs
  - crates/sumi-kurafs-serve/src/management/maintenance/tests/rescue.rs
---

# Inspect a KuraFS pool from recovery

Use the independent console when Sumi cannot start or you need to
inspect a disk without refreshing its installed system. Recovery runs
from the boot image and opens the KuraFS pool, the storage for the
system and its users, read-only. This guide covers revision 6 pools
on the Stage 7F development build of Sumi 0.1.0. To recover a single
file while the owner can sign in, use [item recovery](file-recovery.md).

## Establish which disk you will inspect

**Before launch**, have users save their work and shut down the guest.
Check for other users of the image, including other QEMU processes. The
xtask lock cannot protect against tools that ignore it. Keep the original
image safe. Stop if you cannot establish which image belongs to this
installation. Replacing it would affect every user of the guest.

Use a trusted checkout with the [project toolchain and QEMU](../../desktop.md#start-a-session).
For inspection choose **one** interactive command from the worktree
that owns the image. These commands do not attach a second disk.
For copying, [prepare the destination](#prepare-a-second-disk) before
starting recovery.

| Existing image in this worktree | Command on the host |
| --- | --- |
| `run/disk.img` | `cargo xtask run --arch x86_64 --recovery` |
| `run/aarch64/disk.img` | `cargo xtask run --arch aarch64 --recovery` |

Both open the text recovery console on screen 1. Add `--console` for
the text boot profile. Pass `--recovery` directly to `run` to skip host
refresh and enter recovery before normal storage starts. No host
account file is required. Holding **Shift** during an ordinary launch
can select recovery after the host has already updated the system.
Recovery cannot undo an earlier update.

Treat the source device `/dev/blk0` as fixed. Its driver cannot reliably
signal a replacement. Never swap images under a running guest. If the
attachment is in doubt, shut down, check the image and launch recovery
again. Keep physical access to this unencrypted image restricted.

## Prepare a second disk

Skip this section for inspection alone. For a copy, get permission to
use the destination and preserve any data already on it. Keep the
console and both images private. The recovery menu can write to one
separate, preformatted device at `/dev/blk1`. It cannot prepare or
format that disk. The original pool stays read-only.

| Format | Check before launch | Consequences |
| --- | --- | --- |
| KuraFS | A dedicated pool on the whole disk or in a sole Kura GPT partition. Its only live volume must be a file volume named `export`. No system, trial or provisioning state. | Complete files keep owners, permissions and modification times. **Opening the disk can finish earlier cleanup.** Under space pressure the export pool can release older history. |
| FAT32 | One unambiguous supported volume on the whole disk, in a primary MBR partition or in a GPT basic data partition. Use a clean volume with matching allocation tables. | **Anyone with the disk can read the copies.** Owner and permission information is lost. Modification times use two-second steps. The largest file is 4 GiB minus one byte. |

Use a guest configuration that attaches the source as `/dev/blk0` and
the destination separately **before boot**. The project’s
[QEMU configuration](../../../xtask/src/qemu.rs) uses a second raw drive
`disk1` with a VirtIO block device at PCI slot 8. The recovery boot
tests use disposable images. Keep personal images out of those tests.
If you cannot establish both attachments, stop. A duplicate of the
source, installation media, another system disk or an ambiguous layout
is unsuitable. A backing file replacement can go undetected even on
the second disk. Never swap a live image.

## Check the initial state

Wait for **Sumi recovery** and read the cause and access messages.
Allow about ten seconds for device discovery and opening when there is
no source. If storage is stopped, unavailable or the console cannot
open the pool, leave the disk untouched. An empty listing cannot
establish that files are missing. Check the attachment before retrying.
If Sumi asks for a restart because a writer could not stop, end the
guest safely before a fresh dedicated launch.

On a readable pool, press **Enter** for the menu. **Browse files**
opens an access notice. Press **Esc** to return or **Enter** for the
shell. Run these commands there, one at a time.

```sh
kura status
kura check
```

Expect a public state and a read-only warning. The check gives progress
and a verdict. A clean result covers the completed scan. It cannot
establish that the system can boot or accounts can be verified.
**Check completed with findings** means the pool needs investigation.
Preserve the image and seek a detailed report before considering any
repair. If interrupted, record the check as incomplete. The menu’s
**Check for damage** offers the same check with **Esc** to cancel.
See the [example screens](../../users/kurafs/independent-recovery.md).

## Request one protected read

Keep the display private. Use the local foreground terminal.
**Recovery inspection** asks for a current administrator’s name and
password. The shipped maintenance policy requires membership in
`admin`. Both fields are hidden.
The request expires within two minutes. **Esc** cancels. Repeated failed
attempts can delay further verification, including after a rescan.

| Need | How to ask |
| --- | --- |
| Detailed pool status | Run `kura status --details` in the shell or choose **Inspect health**. |
| Earlier states | Choose **Rewind the pool**. A successful request lists the retained states. |
| Effect of returning to a state | Select an eligible state and press **Enter**. In preview-only mode authenticate at **Recovery inspection**. If recovery allows a change the prompt is **Review a proposed change**. **Esc** leaves either review without applying a change. |

Each request requires a new password check. A preview can describe
losses across the whole pool. On an admitted installation a separate
confirmation can authorize a change. Administrator access cannot
open users’ private homes, service storage or raw disks in the shell.
Only public files reached through publicly searchable directories
are available under `/pool`.

If access stays locked, do not infer which credential or check failed.
A missing or unfinished account record, an unavailable verifier or
uncertainty about the newest saved state blocks protected reads.
Older accounts and public copies cannot substitute. There is no password
reset or first-administrator setup here. Public checks and public
copies remain available on a readable pool.

## Oversee a copy

Use the [menu procedure](../../users/kurafs/independent-recovery.md#copy-files-to-another-disk).
Recovery exports are available through the menu only. A local operator
can select a public folder. Every file and each directory on the way must permit
the requested public access. Service storage and symbolic links are
excluded. For **My files**, let the account owner operate the console.
The owner chooses a file, folder or entire home and must authenticate
separately for the plan and the copy. Neither administrator status nor
an earlier report grants that access.

1. **Check the destination disk.** Compare the format, label, identifier,
   capacity, device and partition layout with the intended destination.
   The short identifier alone can repeat. Stop on any discrepancy.
   Recovery inspects the disk read-only first. **Cancel** is selected
   by default. Confirming write access permits KuraFS cleanup before
   the plan appears. Cancelling later cannot reverse that cleanup.
2. **Review the copy.** Check the target folder, counts, name conflicts,
   omissions and space before approving any copies. The estimate can
   change as the disk fills. For **My files** on FAT32, the owner must
   acknowledge the privacy warning with **Space** before selecting
   **Copy files**.
   **Cancel** remains selected until the operator changes it.

If FAT32 reports an unclean shutdown or disk errors and its allocation
tables agree, **Check earlier copies** permits read-only verification
of a matching attempt only. The report ends this attempt.
Disagreeing tables rule out even that check. Preserve the affected
disk and use another clean destination. Formatting would destroy data.

### Verify the outcome

**Esc** during copying requests a stop. Wait for the worker’s report.
Cancelling cannot undo completed copies or guarantee removal of
unfinished work. A lost connection leaves completion uncertain.
Keep both images intact. After shutdown, have the owner open copies
of the wanted files on a trusted system and check their contents.

Plan review reads pending files synchronously and can take time.
It shows representative unreadable ranges and incomplete reads.
Damage can still emerge during copying. If a folder is too large
to review, select a smaller source folder or a less crowded destination.
See the [selection and listing limits](../../reference/kurafs/independent-recovery.md#recover-files-to-another-disk).

Check all five totals. **Verified** includes earlier copies that passed
verification again. **Partial** counts best-effort copies with gaps.
Keep each `.partial` file with its `.damage.txt` map. **Skipped** counts
entries excluded during selection. **Refused** includes name conflicts
when the operator chooses to skip them. **Unfinished** includes files
with unreadable bytes under the default options. Long reports may
omit individual entries. Repeat with a smaller folder if necessary.

To resume, choose the same source, destination, folder and options.
The default rechecks previous copies against the authorized source.
A different saved state, selection or destination can force a new copy.
Press **F** on the options screen to request a fresh copy explicitly.
This one-off copy has no stored selector for later resume. The next
normal attempt checks its own matching record. Earlier copies and
interrupted staging files can take up space. Conflicts receive numbered names by
default. Press **S** to skip them. Every attempt requires new approvals.

## Install on a new blank disk

**Stop if this guest has ever held files you want to keep.** Check
both the path and the architecture before starting. This procedure
writes one new Kura partition on the entire primary guest disk.
For an existing installation, use
[preserving reinstall](#reinstall-from-the-running-build) instead.
For a development image ready for setup without running the installer,
see [the desktop guide](../../desktop.md#start-a-session).

1. Use a new worktree with no run image. The following example makes
   an empty 512 MiB x86_64 guest disk and fails if the name exists. For
   AArch64 substitute `run/aarch64` in both paths and `aarch64` in the
   launch. The unencrypted disk will hold password hashes and private
   files. Keep the worktree private. The example grants access only to
   the host owner and stops before launch if creation fails.

   ```sh
   (
     umask 077 &&
     mkdir -p run &&
     python3 -c 'with open("run/disk.img", "xb") as disk: disk.truncate(512 * 1024 * 1024)' &&
     cargo xtask run --arch x86_64 --recovery --install-media
   )
   ```

2. Record the path and full **ID** printed by xtask. It identifies
   this attachment for this launch only. Keep both disks attached.
   Stop other programs from using either image. The second disk
   contains the matching installation files and is read-only.
3. On console 1 choose **Install Sumi on a blank disk**, then
   **Check both disks**. Review checks every byte of the target and
   the installation files. A missing partition table alone proves
   nothing. A single nonzero byte, an unreadable sector, a protected
   target or missing identification prevents installation.
4. Compare the **whole** ID with the host line, then check the size,
   system build and proposed layout. Read to the end with **Space**.
   Leave **Cancel** selected on any discrepancy. To proceed, select
   **Continue to confirmation** and type the exact line displayed.
   The short code uses the first eight digits of the disk ID and can
   repeat. The review ticket expires after two minutes.
5. Wait for **Verified**. Shut down and launch with `cargo xtask run
   --arch x86_64` for this example. Follow
   [first administrator setup](../../users/kurafs/independent-recovery.md#create-the-first-administrator).
   A desktop installation includes Edit. Using `--console` for the
   installation selects the smaller text profile.

If the guest stops or the reply is lost, **do not type the confirmation
again**. Keep the image, start recovery without media or host refresh,
and inspect the result. A completed installation may already be ready
for setup. A partial installation stays blocked. Use a separate new
image if you need to start over. Never edit the partition table, clear
the first sector or use an older launcher to force startup.

## Reinstall from the running build

**Make and verify external copies first.** A reinstall writes the
system disk and needs space for another system. A failed
attempt may leave space occupied. It cannot fix an unreadable account
record or repair a damaged pool. Stop if the default system cannot be
identified, a trial is unresolved or a copy is still running.

**Use a disk made from this version or a newer one.** An installation disk
from before Sumi had the `open` command refuses to reinstall once somebody
has saved a choice of app for a file type. Nothing is changed or lost then,
and a newer disk works.

1. Shut down the guest and release the export disk. From the worktree
   that owns the existing installation use the appropriate command.

   ```sh
   cargo xtask run --recovery --install-media --arch x86_64
   cargo xtask run --recovery --install-media --arch aarch64
   ```

   Choose one command. Add `--console` for the text boot profile.
   This launch skips host refresh and prepares a fresh read-only second
   disk with this build's system files. The attached installation stays
   on its original disk. Do not select a different profile by accident.
2. Choose **Reinstall Sumi**, then **Review reinstall**. Authenticate
   with a current administrator's password. Check the target disk,
   Kura partition, pool, default, installation medium, build and space
   against the intended operation. Cancel on any mismatch. An unreadable
   source, a missing pin or a refusal of compatibility or space requires
   investigation. No erase operation follows.
3. Read the full review, choose **Reinstall Sumi** and authenticate
   again as the same administrator. Do not switch disks. Wait for
   **Verified** and shut down. If the result is uncertain, use the
   [verification procedure](#verify-a-system-change) before any new action.
4. Start normally with the same architecture and profile, without
   `--recovery` or `--install-media`. Check the trial notice, log in
   and verify documents, applications and access to saved versions.
   Use [Keep or Discard](#decide-whether-to-change-the-source) after
   checking the result. Online, an authorized administrator can run
   `kura system list` and `kura system keep` or `kura system discard`.

Only Keep changes the default. If you skip it, the following normal
boot tries the previous system. If its files are broken, expect recovery.
Trial writes to shared data persist even after Discard. Neither Discard
nor another boot removes the sealed replacement. The firmware partition
and the host boot files are outside this operation. When Discard leaves
`sys` as the default, an ordinary host launch can refresh it again.
Use explicit recovery to inspect the disk before such a launch.

## Decide whether to change the source

**Protect every user's work first.** A trial decision changes the boot
choice. A rewind can permanently discard newer files, settings and
snapshots across the pool. Even a failed rewind may have shortened
history. Neither operation creates a backup. Check the exported copies
on the second disk, including private files saved by their owners.

Use the local menu. Inspect the disk and partition identifiers, byte
offset and capacity against the device inventory. A change requires
an admitted installation, matching primary and backup GPTs, an
unambiguous Kura partition, clear guards and a current administrator.
Stop on disagreement. End any copy before asking for a change.

| Goal | Decision |
| --- | --- |
| Keep a system that worked | Choose **Keep or discard a trial** and Keep. Require a consumed, compatible system. Keep retains the previous volume. |
| Cancel an armed or used attempt | Choose Discard. Even a missing trial can be cleared if the default is usable. |
| Recover the whole pool | Choose **Rewind the pool**, authenticate to list roots and open a review of one eligible root. Check the target date, digest, discarded states and changes to homes, services and snapshots. Treat unknown counts as possible losses. |

An older installed default can still boot. Trial candidates need the
[system data declaration](../../reference/kurafs/independent-recovery.md#source-actions).
A rewind cannot cross provisioning or a purge, lose the default,
or change an account file, home identity or owner. A changed password
alone can make a recent target ineligible. A rewind cancels an armed
trial. It retains a used attempt only when its system survives.

**Review a proposed change** asks for the administrator’s credentials
before showing the effects. Only **Authorize the confirmed change**
can submit the final approval. Cancel if the prompt is unexpected.

Read to the end of the review with **Space** or **J**. **K** scrolls
back. **Cancel** is selected first. A copy ends this review. Select
**Continue without copying** only after accounting for later work.
For rewind type the displayed `REWIND XXXX-XXXX` with the exact letters,
space and hyphen. For each change use the same administrator
again within the two-minute review window. If access remains locked,
check the installation and credentials before requesting a fresh review.

## Verify a system change

Wait for the result. The storage service releases the writer and checks
the disk through a new reader before reporting **Verified**. Record
the chosen boot system or selected commit. Choose **Look for disks again**
and confirm to obtain a new view. Inspect health and compare the files
or boot selection with your record before resuming normal work.

An uncertain reinstall reply names the last completed check. If only
the inputs or staged blocks were checked, the service did not request
a trial. Even a checked commit needs the replacement files read back.
If the replacement was checked, verify the trial selection separately.
If the writer checked the trial record, the final independent check
still did not finish. A lost reply gives no such progress information.

A refusal reports no publication. If the reply is missing or the
result is unknown, preserve both disks. A change may have reached disk.
Rescan and establish the actual state before any new decision. Never
repeat the previous request on the strength of the old review.

## End the session

Type `exit` in the shell and press **Enter** at the console prompt to
reopen the menu. **Look for disks again** ends the session and discards
`/tmp`. Save any needed observations privately before confirming.
Wait for a new storage report and check the cause and access again.

**Restart** can lead to normal startup and disk writes. Choose
**Shut down** to preserve the source. These power actions need local
confirmation even when accounts cannot be read. **Cancel** is selected
first. Press **Esc** to back out, or **Down** and **Enter** to confirm
the intended action. Wait for QEMU to exit before inspecting the
[stopped image](../../kura.md#inspect-a-stopped-image).
