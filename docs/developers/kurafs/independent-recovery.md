---
title: Check a pool from the recovery shell
description: Run a read-only check, recognize incomplete coverage and help an owner recover a document through the menu.
audience: developers
subsystem: kurafs
topic: independent-recovery
status: current
order: 50
verified_at: "a33a5c2319bd62b8bb7f5fb81faceeae340ef30a"
sources:
  - crates/sumi-proto/src/kura/rescue/blank.rs
  - user-std/rescue/src/blank.rs
  - user-std/rescued/src/session.rs
  - user-std/accountd/src/setup.rs
  - user-std/kurafsd/src/rescue/blank.rs
  - crates/sumi-kurafs/src/pool/recovery/blank.rs
  - xtask/src/kura.rs
  - xtask/src/kura/recipe_tests.rs
  - crates/sumi-proto/src/kura/rescue/action.rs
  - crates/sumi-proto/src/storage/latch.rs
  - crates/sumi-proto/src/screen/login.rs
  - user-std/kurafsd/src/rescue/install.rs
  - crates/sumi-kurafs/src/pool/recovery/reinstall.rs
  - crates/sumi-rescue/src/menu.rs
  - user-std/rescue/src/change.rs
  - user-std/rescue/src/change/tests.rs
  - user-std/kurafsd/src/rescue/actions.rs
  - user-std/kurafsd/src/rescue/tests/source.rs
  - user-std/tools/src/bin/kura.rs
  - user-std/tools/src/bin/kura/online.rs
  - user-std/tools/src/bin/kura/maintenance.rs
  - user-std/rescue/src/link.rs
  - user-std/rescue/src/main.rs
  - user-std/rescue/src/export.rs
  - user-std/rescue/src/export/screens.rs
  - user-std/rescue/src/export/tests.rs
  - user-std/rescue/src/proof.rs
  - user-std/rescue/src/tests.rs
  - user-std/rescue/src/proof/tests.rs
  - crates/sumi-proto/src/rescue/password.rs
  - crates/sumi-proto/src/kura/rescue/export.rs
  - crates/sumi-kurafs-serve/src/export/source.rs
  - user-std/kurafsd/src/rescue/copying/worker.rs
  - user-std/kurafsd/src/rescue/tests/owner_tests.rs
  - crates/sumi-kurafs-serve/src/management/maintenance/check.rs
  - crates/sumi-kurafs-serve/src/management/maintenance/tests/rescue.rs
  - docs/kura.md
---

# Check a pool from the recovery shell

Your program failed to open a document and the installed system no longer
starts. What can someone at the machine check before deciding how to
proceed?

These examples use Fude and `kura` from the **Sumi 0.1.0 development
build with KuraFS Stage 7F**. Use the [independent recovery console](../../users/kurafs/independent-recovery.md)
on x86_64 or AArch64. Start the shell through **Browse files** with a
readable pool. Both tools run from the boot module. This procedure needs
no installed application, SDK, administrator login or direct device access.
On the running installed system, `kura check` follows the ordinary
administrator approval path.

## Run the public check

At the recovery shell, run each command separately.

```sh
kura status
kura check
```

The first command reports the public pool state. A read-only message
means writes are refused. It says nothing about whether a particular
document is intact. If the pool cannot be reached, stop and check the
[attachment and recovery entry](../../kura.md#start-the-independent-recovery-console).

Keep the second command running. It asks the service for more work until
the check finishes. **Both completed verdicts return success.** A script
that tests only the exit status cannot distinguish them.

| Final line in this build | How to proceed |
| --- | --- |
| `Check completed. No damage found. No repairs.` | The scan found no damage. Investigate the original path and the application's access separately. |
| `Check completed with findings. No repairs.` | Let an administrator inspect the report. The public result provides no file names or counts. |
| No recognized final verdict, interruption or command failure | Treat coverage as unknown. Keep the error and ask the operator whether to start a new check. |

These lines are human-readable output. Keep them visible to the operator.
There is no documented machine-readable verdict in this recovery shell.
A stopped command leaves no scan that another invocation can resume.

## Request a detailed report

Hand control of the foreground terminal to a current administrator. Keep
the name and password out of scripts, command arguments, pipes and logs.

```sh
kura status --details
```

The local prompt hides both fields. Escape cancels. An approval gives
one report, leaving the shell's ordinary file permissions unchanged.
A subsequent report requires a fresh prompt. If the command reports
`AccessDenied`, stop. The caller cannot distinguish an unavailable
account record from a rejected credential by that result. A lost
reply also leaves the caller without a report. Never automate a retry.

## Hand a document back to its owner

Suppose the owner wants a copy of `Documents/note` before anyone attempts
a repair. A successful check or a detailed report gives your client no
additional file access. Type `exit` to leave the shell, then hand the
console to the owner. The recovery build of `kura` has no export command.

**Warning.** Paths and results appear on screen. Anyone with a FAT32
disk can read its files. Opening a Kura destination can finish earlier
cleanup on that disk, even if the owner cancels at the next screen.

With a [prepared second disk](../../administration/kurafs/independent-recovery.md#prepare-a-second-disk),
the owner can select **Recover files to another disk** in the menu.
For this example, choose **My files**, enter the account name, use
`Documents/note` as the home-relative source and `Saved` as the
destination folder. Keep the default options. The owner confirms the
disk, supplies their password to review the plan, confirms the copy
and supplies their password again. Private FAT32 copies also require
an explicit privacy acknowledgement on the plan screen.

On an empty, writable destination, a successful copy of this readable
file appears as `Saved/note`. Check the final report for the actual
name and a verified copy. A collision can change the name. With the
default options, unreadable bytes leave the file out of the copy and
increase the **Unfinished** count. Even `Copy finished.` can appear
with unfinished files. A lost reply leaves the result unknown.
Ask the owner to [check what was saved](../../users/kurafs/independent-recovery.md#check-what-was-saved)
before trying again. A plan alone gives no evidence that the file arrived.

## After a system change

Only a local administrator can confirm reinstall, a trial decision or
rewind in the menu. An application cannot reuse a password check, drive the
menu through `kura` or retain a working recovery handle across a
change. There is no new SDK entry point. End the diagnostic session
and wait for a fresh view.

After a preserving reinstall, the old and new systems share the same
application files, service data and home documents. A document saved
during a trial remains changed after Discard. Reopen the file using a
fresh grant. Do not assume the previous system will undo a format
migration. The [trial checks](../../reference/kurafs/independent-recovery.md#source-actions)
cover Sumi service records. Application-specific formats remain the
application's responsibility.

For example, a test may write a new document at commit 13 after a
rewind from 13 to 12. A cache indexed by 13 alone can now return the
old document. Reopen the file and verify its current contents before
reporting a successful recovery. See the [operator checks](../../administration/kurafs/independent-recovery.md#verify-a-system-change).

## Recognize a new installation

If recovery reports no partition table, stop the document check.
Files may still exist on the disk. The shell has no installation
command. The [blank installer](../../reference/kurafs/independent-recovery.md#blank-installation)
belongs to the foreground menu on console 1. Its handle never reaches
the shell or your application. A missing account file gives an
application no authority to create an administrator.

To test a desktop application's first launch, use an isolated new
desktop image on either architecture. The operator must finish setup
and log in before starting the application. Edit should already be
available in `/applications/Edit.app`. A console-only image may lack
it. If the owner removes Edit, refreshing the system or reinstalling
while keeping data leaves it removed. Check for an available handler
each time you open a document. The installation source under `/sys`
does not establish that the owner still has the application installed.

## Keep the application boundary clear

The [menu client](../../../user-std/rescue/src/export.rs),
[prompt implementation](../../../user-std/rescue/src/proof.rs) and
[private service messages](../../../crates/sumi-proto/src/rescue/password.rs)
are internal to Sumi. They provide no public SDK or scripting interface.
A recovery shell cannot start your application from the installed pool.
For a working system and a saved version of one document, follow
[Recover a saved file from a script](file-recovery.md).
The [recovery reference](../../reference/kurafs/independent-recovery.md)
covers the inspection commands, export options and limits.
