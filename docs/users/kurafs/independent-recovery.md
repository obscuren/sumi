---
title: Check a disk when Sumi won’t start
description: Check the disk, save files and decide when to ask an administrator for help.
audience: users
subsystem: kurafs
topic: independent-recovery
status: current
order: 50
verified_at: "a33a5c2319bd62b8bb7f5fb81faceeae340ef30a"
sources:
  - docs/users/kurafs/assets/recovery-install.png
  - docs/users/kurafs/assets/first-administrator.png
  - crates/sumi-rescue/src/cause.rs
  - user-std/rescue/src/blank.rs
  - user-std/kurafsd/src/rescue/blank.rs
  - user-std/logind/src/setup.rs
  - user-std/tools/src/bin/passwd.rs
  - crates/sumi-accounts/src/lib.rs
  - user-std/dispd/src/state/tests/login.rs
  - xtask/src/kura/recipe_tests.rs
  - docs/users/kurafs/assets/recovery-reinstall.png
  - docs/users/kurafs/assets/recovery-trial.png
  - user-std/dispd/src/login.rs
  - user-std/logind/src/console.rs
  - user-std/kurafsd/src/rescue/install.rs
  - crates/sumi-rescue/src/confirm.rs
  - crates/sumi-rescue/src/menu/tests.rs
  - user-std/rescue/src/dialogue.rs
  - user-std/kurafsd/src/rewind_view.rs
  - user-std/rescue/src/change.rs
  - user-std/rescue/src/change/tests.rs
  - user-std/kurafsd/src/rescue/actions.rs
  - user-std/kurafsd/src/rescue/tests/source.rs
  - docs/users/kurafs/assets/recovery-rewind.png
  - user-std/kurafsd/src/export/wire/damage.rs
  - crates/sumi-kurafs-serve/src/export/plan.rs
  - docs/users/kurafs/assets/recovery-menu.png
  - docs/users/kurafs/assets/recovery-check.png
  - docs/users/kurafs/assets/recovery-prompt.png
  - xtask/src/kura.rs
  - user-std/dispd/src/shift.rs
  - user-std/rescued/src/screen.rs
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
  - user-std/rescue/src/link.rs
  - user-std/rescue/src/proof.rs
  - user-std/rescue/src/tests.rs
  - user-std/tools/src/bin/kura.rs
  - crates/sumi-rescue/src/action.rs
  - crates/sumi-rescue/src/menu.rs
  - crates/sumi-proto/src/rescue/password.rs
  - crates/sumi-kurafs-serve/src/management/maintenance/tests/rescue.rs
---

# Check a disk when Sumi won’t start

If you see **Sumi recovery** instead of the login screen, you can check
the disk for damage without changing it. Anyone at the keyboard can run
the check. You can also [copy files to another disk](#copy-files-to-another-disk).
If Sumi starts normally and you just need a missing file,
[get an earlier copy](file-recovery.md) in your own account.

These steps cover Sumi 0.1.0 development builds of KuraFS Stage 7F.
The screenshots use test disks.

## Open the menu

**Before starting Sumi**, decide whether the disk must stay exactly as
found. If so, ask the person who starts Sumi to use
[the dedicated recovery launch](../../administration/kurafs/independent-recovery.md).
An ordinary launch may update system files before you can enter recovery.

1. If recovery is already open, wait for the storage report. To request
   recovery during an ordinary start, hold **Shift** as the keyboard
   connects and keep holding it for at least 1.5 seconds.
2. Read the message at the top. A **pool** is the storage that holds the
   system and everyone’s files. If Sumi cannot open it, stop and ask for
   help. That message alone does not mean your files are gone.
3. At **Press Enter for the recovery menu**, press **Enter**. Use **Up**
   and **Down** to move the `>` marker. Press **Enter** to choose.

![Recovery menu with Browse files selected, Check for damage two rows above and Recover files to another disk immediately below.](assets/recovery-menu.png)

**Figure 1. Choose an action on x86_64, Stage 7F.** From **Browse files**,
press **Up** twice to reach **Check for damage**. The blank installation option is unavailable
because the primary disk already contains Sumi.

## Run a check

Choose **Check for damage**. Wait for a final message. Press **Esc** to
stop early and go back. A stopped check leaves the result unknown.

| Message | What to do |
| --- | --- |
| **No damage found** | The check finished without finding damage. If Sumi still won’t start, tell your administrator what the first screen said. |
| **Check completed with findings** | Keep the disk safe and ask an administrator to inspect it. The check made no repairs. |
| **Coverage incomplete** | Wait while the check is running. If it stopped, you can start a new check on a readable disk. |

If you chose **Browse files** by mistake, press **Esc** at the notice.
If you already pressed **Enter** again, you’re in the recovery shell,
where you can type commands. Type `kura check` and press **Enter** to
run the same check. Type `exit` after it finishes to return to the
console prompt.

![The recovery shell shows kura check followed by Check completed. No damage found. No repairs.](assets/recovery-check.png)

**Figure 2. A completed check on ARM64, Stage 7B.** Wait for the result
above the next shell prompt. The example disk passed. The public check
keeps private file details hidden.

## Copy files to another disk

Ask the person who starts Sumi to [attach a prepared second disk](../../administration/kurafs/independent-recovery.md#prepare-a-second-disk).
Keep both disks and the screen private. File names and results appear
on screen. Anyone with a FAT32 disk can read the copies.

From **Browse files**, press **Down** once and **Enter** to choose
**Recover files to another disk**. Use **Esc** to cancel. Press
**Enter** to submit each field and continue from the options screen.

1. Choose **Public folder** and enter a folder such as `/pool/etc`.
   For private files choose **My files**. Enter your own account name
   at the hidden prompt. Enter a path from your home, such as
   `Documents/note`. Leave it empty for your whole home. Only files
   you own and can read qualify.
2. Enter a folder on the second disk, such as `Saved`, or leave it
   empty for the top folder. Leave the options as shown to check
   earlier copies, number conflicting names and skip damaged files.
   Press **F** for a fresh copy or **S** to skip conflicting names.
   Use **B** only if you also want incomplete files with missing data
   replaced by zeros.
3. **Check the destination disk.** Compare its name, size and format
   with the disk you prepared. Stop if anything differs. **Opening a
   Kura disk can finish earlier cleanup on it. Cancelling later cannot
   undo this.** To use the disk, move from **Cancel** with **Down**
   and press **Enter**. For **My files**, enter your password at the
   hidden **Private file recovery** prompt.
4. **Review the copy.** Use **J** and **K** to scroll. Check the source,
   destination and available space. If you see a privacy warning for
   your files on FAT32, press **Space** only if you accept that anyone
   with the disk can read them. To start, press **Down** to select
   **Copy files**, then **Enter**. For **My files**, enter your own
   password again. An administrator’s password cannot replace yours.

If the disk offers only **Check earlier copies**, the last session may
have ended unexpectedly. This checks an earlier matching copy without
writing. You need a clean disk to copy files. If either disk is refused
or the password check fails, keep both disks safe and ask for help.

The review can take time because Sumi reads the files to check for
damage. Check the unreadable ranges and skipped files before copying.
More damage may appear during the copy. If you interrupt a normal copy,
choose the same files, disk, folder and options to check earlier copies.
**F** makes a separate copy. A later normal attempt cannot resume that
one-off copy.

### Check what was saved

Press **Esc** during copying to stop. Wait for the final report before
shutting down. Copies and incomplete files can remain on the second
disk. Use **Up** and **Down** to read the report and **Enter** to leave.

Count only **Verified** files as complete. A `.partial` file has a
`.damage.txt` report that identifies missing data. Keep the two together.
Check **Skipped**, **Refused** and **Unfinished** even if the screen says
**Copy finished.** With the default options, files that Sumi couldn’t
read in full count as **Unfinished**.

If the result is unknown, keep the original safe. Try
the same choices again with the same disk and leave **F** on the
default resume setting. If the selection was too large, choose a
smaller folder.

## Ask for a detailed report

**Inspect health** opens **Recovery inspection**. Ask a current
administrator to enter their name and password.
Both fields stay blank as you type. Press **Enter** after each one.
If you opened it by mistake, press **Esc** to cancel. You can still run
the public check on a readable disk if access to details stays locked.

![Recovery inspection prompt with the cursor at the empty administrator name field and a reminder that Escape cancels.](assets/recovery-prompt.png)

**Figure 3. An administrator request on x86_64, Stage 7B.** Each
detailed report requires a new request. For personal copies use the
separate **My files** option.

## Reinstall Sumi and keep your files

If Sumi itself won’t start, an administrator can put a separate copy of
the system on the same disk. This keeps accounts, homes, applications,
service data and compatible saved versions. It needs extra space and
cannot repair a failing disk or restore a lost password. A replacement
can still take up space after an interruption or if you discard it.
Discard also leaves files you saved during the trial in place.

**Save important files first.** [Copy them to another disk](#copy-files-to-another-disk)
and check the copies. Shut down. Ask the administrator to
[start recovery with the installation disk](../../administration/kurafs/independent-recovery.md#reinstall-from-the-running-build).

1. Choose **Reinstall Sumi**. Press **Down** to select **Review reinstall**
   and **Enter** to continue. At **Review a proposed change**, the
   administrator enters their name and password to see the review.
2. Check the disk, the system to install and the space it needs. Press
   **J** and **K** to scroll. **Esc** cancels. If anything is unfamiliar
   or the review fails, stop and ask for help.
3. At the end, leave **Cancel** selected unless you’re ready. To go
   ahead, choose **Reinstall Sumi**. At **Authorize the confirmed change**,
   the same administrator enters their name and password again.
   Wait for **Verified**. If the result is uncertain,
   [check the disk again](../../administration/kurafs/independent-recovery.md#verify-a-system-change)
   before making another change.

![Reinstall review showing the target disk, the new system and the space needed. Cancel is selected.](assets/recovery-reinstall.png)

**Figure 4. Check the proposed change on x86_64, Stage 7E.** The top
line under the heading identifies the disk that will change. The
installation disk supplies the new system.

Shut down and start normally. **You get one try.** Check that you can
sign in, open files and use your applications. Ask the administrator
to [keep the new system](#change-which-system-starts) if it works.
Otherwise the next start tries the previous system. If that still
fails, expect recovery. Files saved during the trial stay saved even
if you discard the trial.

![Login screen with a one-time trial notice above the name and password fields.](assets/recovery-trial.png)

**Figure 5. Recognize a trial on ARM64, Stage 7E.** The notice explains
what happens on the next start and gives the administrator a command
to keep the new system.

## Change which system starts

If a new version of Sumi was set to start once, ask an administrator
to choose **Keep or discard a trial**. Choose **Review Keep** or
**Review Discard**. The administrator enters their name and password
to read the review and again to confirm the choice. Keep makes the
version already tried the usual choice. Discard cancels the trial and
leaves the previous choice in place. Neither option removes files.
A used attempt can mean startup failed. Keep the trial only if you
know it worked.

## Return the whole disk to an earlier state

**Everyone can lose work.** A rewind takes the whole pool back in time.
A new file or a later edit can disappear from every account. Even an
interrupted rewind can remove earlier states. For one lost file, use
[file recovery](file-recovery.md). Have each person
[save files they still need](#copy-files-to-another-disk) before going on.

1. Ask an administrator to choose **Rewind the pool**. Enter the
   administrator name and password to list earlier states. Choose one
   and sign in again to see what would change.
2. Check the disk, date and files affected. Press **Space** to read the
   next page. **Esc** cancels. If a password or the owner of a home
   folder could change, Sumi blocks the rewind.
3. Choose **Copy current files to another disk** if anything needs saving.
   After copying, start again with a new review. Leave **Cancel** selected
   if you are unsure.

![Rewind review for a test disk. Commit 12 would replace 13. One entry changes in etc and Cancel is selected.](assets/recovery-rewind.png)

**Figure 6. Review the losses on x86_64, Stage 7D.** In this example
one file changed after the chosen state. Returning to 12 loses that edit.

Only when everyone is ready, the administrator can choose **Continue
without copying**, type the exact text shown on this computer and
enter the same administrator’s credentials again. Wait for **Verified**.
If the result is unknown, stop. Ask the administrator to
[check the disk again](../../administration/kurafs/independent-recovery.md#verify-a-system-change)
before trying anything else.

## Install on an empty disk

**If you expected to find files, stop.** A missing partition table
can mean the disk was damaged. Use these steps only for a new disk
that the person starting Sumi has
[prepared for installation](../../administration/kurafs/independent-recovery.md#install-on-a-new-blank-disk).

1. On console 1 choose **Install Sumi on a blank disk**, then
   **Check both disks**. Leave both disks connected. The check can
   take several minutes. If Sumi cannot verify the disks, stop.
2. Compare the full **ID** and size on the review with the disk you
   intended to use. The ID appears on the computer that started
   Sumi. Press **Space** to read the next page. If you have any doubt,
   press **Esc**. Checking and cancelling leave both disks unchanged.

![Installation review showing the primary disk ID and size, a separate installation disk, the proposed partition and Cancel selected.](assets/recovery-install.png)

**Figure 7. Check the target on x86_64, Stage 7F.** This example
uses a 320 MiB test disk. Your ID will differ. Check the entire line
before continuing.

3. **Creating the partition cannot be undone.** Choose **Continue to
   confirmation** and type the exact line Sumi displays, including
   `INSTALL`, the space and the hyphen. An empty line cancels.
   Once you press **Enter** with the correct line, leave the computer on.
4. Wait for **Verified**. Shut down and start Sumi normally without
   the installation disk. If the result is uncertain or the computer
   stopped, ask for help before doing anything else. Do not repeat
   the installation.

## Create the first administrator

A new Sumi installation needs one person who can approve system
changes. If the desktop asks you to use console 1, press
**Ctrl+Alt+F1**. On a shared computer, agree who will do this before
entering any details. Setup can finish on only one console.

![Console 1 asks for the first administrator’s account name and explains that this account can approve system changes.](assets/first-administrator.png)

**Figure 8. Start setup on ARM64, Stage 7F.** The **Account name**
question appears before the usual login prompt.

1. Choose a short account name, for example `carol`. You may leave the
   full name empty. Press **Enter** after each answer.
2. **Wait for each password prompt** before typing. Typing ahead can
   show your password on screen. At the prompt, typing is hidden. Sumi
   accepts 1–256 bytes here and when changing it later with `passwd`.
   Some characters take several bytes.
3. Check the name. Type `yes` and press **Enter** to create the account.
   Any other answer cancels creation. Wait for Sumi to say the
   administrator was created.
4. Sign in at the console or press **Ctrl+Alt+F6** for desktop login.
   On a new desktop installation, use **Super+Space** and search for
   **Sumi Edit**.

After an interruption, start normally. If you see the login prompt,
use the account you just made. If setup asks again, check that this
is the new disk before answering. A read-only disk cannot complete
setup. Missing accounts on a previously used disk need help from an
administrator.

## Get help or leave

**Before leaving**, tell anyone using the computer. A restart can lead
to a normal startup that writes to the disk. To keep it as found,
choose **Shut down**. The first choice is **Cancel**. Press **Esc** to
go back, or press **Down**, check the selected action and press
**Enter** to confirm.
