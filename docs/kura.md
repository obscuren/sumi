# KuraFS operator guide

Run `kura --help` in Fude for the command table. The tool is an ordinary
program in the boot command set. Use the same commands in a console or
the desktop terminal. The service resolves the caller's authority. A
normal application never opens the disk to run a command.

## See what uses space

`kura usage` shows the caller's view of space. Use `kura volume list` to
find accessible names and `kura usage home/NAME` for a specific home.
Private details require additional authority. Reported sizes are bytes.

- Logical file lengths include holes. A same-volume clone can have a large
  logical size while sharing data with its source.
- Live, history and automatic usage account for physical storage. Unique
  bytes describe what only that snapshot holds. A pending removal, a
  surviving clone or a rewind point can delay reuse.
- The system reserves space for recovery and essential work. Ordinary
  writes can fail before every block is occupied. Removing a large file
  can take multiple commits to release its storage.

If a host refresh reports that retained pool rewind points hold
space needed by a particular write, older commits still protect blocks
the write could otherwise use. Deleting a named snapshot need not help.
The launcher can still boot the previous system. Stop the guest
before copying or inspecting the disk. A separate build sync can
already have published earlier steps. Other refusals can still say only `NoSpace`.
Follow the [space checklist](administration/kurafs/space-and-alerts.md).

## Save and recover a file

Use `kura restore PATH` to browse saved versions and recover a file or
folder. For a simple read-only view use `kura versions` and `.versions`.

For example, from your home with an existing file named `note`, save a
snapshot before editing it. Pick a name you haven't used before.

```sh
cd ~
kura snap before-edit
kura snap --list
kura versions note
```

Read the version names first. Copy the file to a fresh destination and
check its contents before replacing anything. If exactly one name matches
the example, the following commands restore that version.

```sh
cp .versions/*-before-edit-*/note restored
cat restored
```

`.versions` is a read-only view. A live directory can expose versions of
an entry that has since been deleted. If the directory itself disappeared,
start at its closest surviving parent. Permissions still apply to the
saved path. Close readers before removing a snapshot. Reopen files and
rescan directory watches after a service restart.

By default `snap` uses your home. Use `kura snap home/NAME LABEL` for
an explicit volume. The numeric ID in the list selects one point with
`kura snap --info ID` or `kura snap --remove ID`. A held or protected
point cannot be removed this way. An invalid wall clock can pause
automatic history. So can a date that is set back: automatic points
pause until the date passes the latest one. Manual saving remains available. Home retention uses
UTC buckets. Hourly snapshots last 24 hours, daily points last 14 days,
and weekly points last two calendar months. An automatic point can
cover multiple tiers. Space pressure can shorten automatic history.

## Recover an item or a tree

For the version picker run `kura restore note` or `kura restore Projects`
in Fude. Use the same command in the desktop terminal and on a console.
The history follows the name, so use the old path after a rename. If
several parent directories disappeared, start with the full missing path.
The command searches from the nearest directory you can still open.
You must be able to traverse and read the selected saved entry.

Inside saved folders the picker shows only children you can read. A full
comparison or recursive action requires access to the whole selected tree.

Use Up and Down to select a save, Right to expand equal adjacent file
versions, Enter to view a file or open a saved folder, and Left or Esc
to return. Use Page Up and Page Down to scroll. D compares the saved file
(minus) with today's file (plus). For folders, D shows what restoring
would do. A minus in a file diff and a removal from a folder have
different meanings. `NO_COLOR=1 kura restore note` disables colours.

R opens the action menu with **Restore as a copy** selected. C goes
straight to copy review. In a saved folder select a child first to act
only on that child. To recover the folder itself use R on its history row.

| Choice | Result |
|---|---|
| Copy | Create a new sibling, for example `note (restored 2026-12-15 13-00).txt`. The suffix uses UTC, or the snapshot number for an unknown time. A collision adds a number. Existing names stay intact. |
| Restore in place | Restore a missing path or replace the entire existing item. An exact folder replacement removes every live-only entry below it. |
| Merge | Add saved-only entries to an existing folder. Keep live-only entries, identical files and type conflicts. Keep differing files by default. Space toggles individual file conflicts in review. The other merge option takes all differing saved files. |

Scroll through the target, operation, costs and affected names.
**L** acknowledges the listed removals or overwrites. **P** approves
creating the missing parent chain. Enter opens a final confirmation
with Cancel selected. A changed target, expired approval or unavailable
undo requires a fresh review. Esc cancels the decision. Q leaves the
browser from the history view. If the operation has already been sent,
look it up before trying again.

### Undo and space

Any replacement that displaces live entries, and any merge that makes
changes, first saves the whole destination home, including accepted
edits since the previous snapshot. Only the owner with ordinary save
authority can do this. No administrator prompt grants a bypass. If
Kura cannot preserve a recoverable version, choose an independent copy
where you have permission and space. New directories are private and
new files are private and non-executable. Kura never imports another
user's identity or privilege bits. The saved version retains the
original metadata.

Keep the **undo GUID** from the result. Select its `before-restore-…`
entry at the same path or use `kura restore note --from "$UNDO" --replace`
in a terminal. Undoing a replacement saves the displaced state again.
Each manual point costs 2,048 bytes plus storage retained by the point.
Later changes elsewhere in your home can grow that charge. These points
survive logout, reboot and automatic cleanup. When you no longer need one,
use `kura snap --list`, verify the label and use `kura snap --remove NUMBER`
with the numeric snapshot number. An approved purge can also destroy
saved content. Check the purge scope before approving it. A receipt records
a past operation. It can still name an undo point after an explicit removal
or purge. Check the current listing for availability.

### Scripts and uncertain outcomes

Use `kura restore --help` for the grammar. Start with a listing and
choose a 32-character lowercase snapshot GUID. The short number in the
browser is for display and snapshot administration. Use `--` before a
path beginning with a dash, for example `kura restore --list -- -draft`.

```sh
kura restore note --list --json
kura restore note --from "$ID" --preview
kura restore note --from "$ID" --copy --to recovered.txt
kura restore note --from "$ID" --diff --json
kura restore note --from "$ID" --replace --expect "$HASH" --yes --json
kura restore Projects --from "$PROJECT_ID" --merge --yes --json
kura restore note --result "$OP" --json
```

An explicit copy may create a file without a prompt. Its `--to` parent
must already exist. Unattended replacement, merge or recreation of
missing parents requires `--yes`. Scripts keep conflicts on merge.
Use the mode's `replace_hash` or `merge_hash` from a successful diff
to bind `--expect`. A null hash means the plan could not be approved.
Without that option `--yes` accepts the state reviewed in this invocation.

Machine output uses one `kura.restore.v1` JSON object per line. Read all
records through `end` and check the exit status. Missing final output,
an `error` record or an incomplete comparison cannot establish equality
or success. Byte counts, UTC nanoseconds and other 64-bit quantities
are decimal strings. A missing time is null. A bounded preview reports
its next offset. The [machine contract](superpowers/specs/2026-12-15-sumi-kura-stage5-m-restore-design.md#machine-output)
describes the fields. Receipt lookup returns null for temporary counts.

| Exit | Meaning |
|---|---|
| 0 | Completed, including differences, empty history and unchanged results |
| 2 | Invalid command or missing consent |
| 3 | Unavailable or inaccessible history |
| 4 | Conflict, changed review, or busy service |
| 5 | Capacity, quota or undo refused |
| 6 | Incomplete comparison or unsupported operation |
| 7 | I/O failure or saved-only outcome |
| 8 | Outcome indeterminate |
| 130 | Decision cancelled |

The operation ID goes to standard error before submission. After a lost
reply use `--result` with **that operation ID and the selected source path**.
A `saved_only` receipt means Kura saved an undo point but did not publish
the replacement. A successful receipt records the destination and any
undo GUID. The service keeps the last 512 receipts. An unavailable receipt
does not establish that the write failed. Inspect the live file and
snapshot list before deciding what to do. Never replay a write blindly.

Publication is bounded to 4,096 create/remove actions, 8 MiB of copied
payload, 16 MiB of displaced file lengths and a 2 MiB inventory budget
per tree. Metadata, path length, quota and space checks can refuse
smaller jobs. Inspect or recover a smaller subtree when necessary.
A folder is always published as a unit. Previews cover up to 64 KiB of
text or 4 KiB of binary data per window. File comparisons inspect up to
1 MiB per side with bounded line and work budgets.

## Administration

Privileged edits require the policy grant for that operation. Verify
the target shown by the trusted prompt. If it changed while approval
was pending, inspect the current state before trying again.

| Command | Effect |
|---|---|
| `kura quota NAME 4GiB --warn 3GiB` | Limit the named home and set its warning threshold. |
| `kura volume create docs` | Create `data/docs`. |
| `kura volume limit docs 2GiB` | Set a data volume's limit. Zero clears the limit. |
| `kura volume reserve docs 128MiB` | Guarantee capacity if space permits. Zero clears it. |
| `kura volume remove docs` | Remove an eligible empty data volume. |
| `kura clean PATH...` | Remove the approved live file or directory tree, retaining saved versions. Each path gets a separate decision and result. |
| `kura clean --snapshots home/NAME --before 2026-01-01` | Remove eligible automatic points strictly before midnight UTC on that date. Omitting the date selects all eligible automatic points. |

Review each cleanup result. An earlier path may succeed even if a later
path fails. A path that is too large to preview safely is refused. Owner
notices can appear again if a delivery acknowledgement is lost. Cleanup preserves saved history.

## Permanently removing a path

`kura purge --list DIR` lists readable names in that directory's saved
versions. `kura purge PATH` considers **every incarnation of the name**
and its descendants on the same home or data volume, even when deleted.
It permanently removes them from live and saved trees. Affected points
keep their labels and times but receive new GUIDs. `kura snap --list`
and `--info` report their rewrite count and most recent actor, UTC
nanoseconds and operation ID.

**All users lose their entire pre-purge crash rewind window.** The
one-use administrator decision names this loss, the path, owners, save
count, commit range and shared block count. Answering No is the default.
`-f` skips only the local question. A warning too long to display in
full is refused. Close history readers first. Holds, protected points,
unresolved work, inconsistent replicas, insufficient space, quota or a
stale decision can prevent the operation. Current bounds include a
512 MiB partition and 32,768 inspected keys across recoverable views.

Kura overwrites and verifies identified exclusive physical blocks.
Other names sharing storage keep their data. This cannot erase private
copies, earlier unidentifiable free space, logs, backups or sectors a
device remapped. After interrupted publication, restart normally to let
the boot owner finish the recorded operation. If validation fails, keep
the image intact. Never clear a maintenance record by hand. See the
[recovery protocol](superpowers/specs/2026-12-15-sumi-kura-purge-recovery.md).

## Removing a user

A new home can have automatic history even if its owner never logged in.
`userdel -r NAME` can remove live files. It cannot discard saved points.
If `userdel` reports saved history, inspect `kura snap --list home/NAME`.
Preserve any files you need. Remove only the eligible points you intend
to discard. The cleanup command in the table applies to automatic points
only. A saved point can still protect the home while its removal finishes.
A logged-in user must also log out before removal.

## Pool health and maintenance

A [storage warning](users/kurafs/space-and-alerts.md) can arrive while
an approval is open. The service can deliver a known warning without
scanning the disk. Waiting for approval can pause background work for
at most 120 seconds in any 240 seconds across all requests. A save
can still invalidate a pending `kura status --details`. On `BUSY`,
review the current state before asking again.

`kura status` prints the pool's state as one word and a plain line. Any
user can run it. `kura status PATH` reports on one of your own files:
whether its copies are good, when every byte was last read back, damaged
ranges, and a saved version that may hold good data. Only the file's
owner gets an answer. Group members and administrators are refused. Both
read recorded evidence and never start a scan.

| State | Meaning |
|---|---|
| Healthy | No known problem. It does not say how recently the pool was verified. |
| Degraded | Some data needs repair. Files with a good copy keep working. |
| Read-only | Files can be read. Every change is refused. |
| Stopped | No safe view. The pool is not used until it is opened again. |
| Unavailable | The storage device cannot be reached. |

A known fault is saved with the pool. It stays Degraded across restarts,
and after its repair, until a scrub completes clean. A restart never
improves health. A `kura check` that finds faults turns the pool Degraded
the same way: a later clean check does not clear it, only a clean scrub.
On a read-only mount the check's findings are kept only until unmount.
So is what reads find there: a bad copy or damaged range still shows in
`kura status PATH`, which then adds "The pool is read-only: this evidence
is not saved.", and `kura status --details` says the findings are kept in
memory only. Nothing is repaired or written on a read-only mount. The next
writable mount does not know those findings, so it can look healthier
until a read or scrub finds the damage again.
A finding about allocation only (leaked or doubly used blocks) may have
no repair path yet, so such a pool stays Degraded until it is recovered.

When Kura repairs one of your files, or finds one with no good copy left,
you get a notice: "report.txt repaired" or "report.txt damaged". It
names the file by its current path, as far as you can still reach it. Unusual characters in the name are shown escaped,
and a very long path is shortened. A file that was removed or moved out
of your reach shows as "File damaged" or "File repaired" alone. So does a
file Kura could not find quickly: the search visits at most 512 folders
and 16,384 entries, so a file buried deeper in a very large home shows
without its name. On the desktop the notice shows in the panel, in place
of the clock for about 12 seconds, as soon as it is recorded; a console
prints it before its next prompt, with the file's full path. Notices from
before you logged in come at login. Showing the notice dismisses it, and
a dismissal can wait in memory if the pool is busy or an approval
holds background work. It does not force an early save of other edits
during the hold. Your next notice can appear while the first dismissal
waits. If Kura restarts first, it can appear once more. Other users
and administrators never see which file it was. The administrator's
history records only that a file was repaired or damaged. Damage to
service storage, or to a file that was removed, given to another owner or
could not be read before the notice could be written, gives the
administrator a health alert and no notice. A notice for a file on a data
volume (`data/NAME`) always shows "File damaged" or "File repaired" alone:
data volumes have no path in the file tree yet. If Kura
had to give up health events because too many were waiting, `kura status
--details` counts them under dropped diagnostics. A notice of a kind
newer than this version of Sumi shows as "Storage notice", so it can
still be dismissed and the notices behind it still come.

Every logged-in session is also alerted at once, as ZFS's zed alerts an
administrator, when the pool turns degraded, read-only or stopped: the
panel shows "Storage degraded", "Storage read-only" or "Storage stopped"
in place of the clock, and a console prints the same line, after "Kura:",
before its next prompt. When Kura finds damage it has no good copy to
repair from, only administrators' sessions (those `kura.maintenance`
allows) are alerted, with "Storage damage found"; other users never see
that alert, though a damaged file of their own still reaches them as the
notice above. An alert never names a file or counts anyone's files. Each
kind of alert comes at most once an hour. Alerts are not replayed: if the
pool is not healthy when you log in, you see its state once instead
("Storage degraded"), once per shell or desktop session. Alerts are kept
in memory only, so a Kura restart starts the hour again.

The commands below ask for an administrator's password in the trusted
box every time. The approval is never remembered. Ordinary users are
refused. VOLUME is `home/NAME`, `data/NAME`, or a system volume (`var`,
`etc`, `usr`, `applications`), as in `kura snap`. Any other bare NAME
means `data/NAME`, as in `kura volume limit`.

| Command | Effect |
|---|---|
| `kura status --details` | Full pool report: coverage, last scrub, active work and pending repairs. |
| `kura check` | Read-only check of the whole pool. No repairs. Findings turn the pool Degraded until a clean scrub. It runs only while the command stays attached. Stopping the command stops the check. |
| `kura scrub [start\|pause\|resume\|cancel]` | Verify every copy and queue repairs from good copies. Kura also scrubs on its own about weekly. `start` is the default. |
| `kura set copies=1\|2 VOLUME` | Set how many copies new data gets. Existing data keeps its copies until converted. |
| `kura protect VOLUME [preview]` | Show what a conversion to the volume's policy would replace and cost. |
| `kura protect VOLUME start\|pause\|resume\|cancel` | Run a conversion of existing data. Snapshots stay unchanged. |

A request that does not fit is named and not retried: a scrub or
conversion already running, nothing to pause, copies already at that
number, or nothing to convert. A conversion does not start while some
data has a quarantined damaged copy. Repair it first with a scrub. If the
pool changed after you approved, nothing was changed. Run the command
again.

## Sealed systems and the one-shot trial

A pool can keep more than one sealed system. The first is `sys`; one
staged next to it is `system/` and the 32 hex digits of its uuid. The
installation record says which is the default, the one a normal start
boots. A trial starts another system once, against the current data,
and the default stays until you keep the trial. Nothing decides on its
own that a trial went well. Each command asks for an administrator's
password (`kura.maintenance`) every time and prints the systems
afterwards.

| Command | Effect |
|---|---|
| `kura system list` | Each system: its name, uuid, and whether it is the default, the trial (armed for the next start, or started), retained, or not usable. |
| `kura system try SYSTEM` | Arm SYSTEM (`sys`, `system/HEX`, or a staged system's uuid as 32 hex digits) to start once, at the next boot (its first writable `kurafsd` start consumes it; a `kurafsd` restart within a boot keeps the system that boot started with; a read-only start leaves it armed). Refused while another trial is armed, for the default, and on a pool without a default (recreate it). |
| `kura system keep` | Make the trial that a start tried the default. The old default is kept as a retained system. |
| `kura system discard` | Drop an armed or started trial. The default stays. |

A trial boots once: a later boot, which consumes nothing, boots the
default again. A discarded or replaced trial, and an old default after a
keep, are no longer protected, but no command removes them yet.
The list prints `(name not shown)` for a system whose name has a `.` or
`..` part, and `(no volume)` for one the record names that is gone. The
password box names a system by its name, or by its uuid if the name is
longer than a staged one.
Try, the first trial start and Keep require a compatible architecture,
pool format and feature set. Since Stage 7D the sealed system must also
declare data version 1 in manifest 2. Sumi checks the stored accounts
and services. Older defaults still boot. You can discard an incompatible
trial.

A disk whose installation record names no default system (one made
before KuraFS 6L-2) is not served at all: Sumi starts the recovery
console, which says the disk must be recreated, and its files can still
be looked at there. To recreate it, move it to a safe place first, then
follow the [desktop guide](desktop.md#start-a-session) to create and
copy a new staging image for your architecture. A new `kura-image --run`
defaults to console setup. It can also keep an existing staging image.
Confirm which file you have before copying it.

To [install in recovery](administration/kurafs/independent-recovery.md#install-on-a-new-blank-disk)
use only a new, empty disk. An absent partition table, a missing account
or an interrupted installation never establishes that a disk is empty.

## Start the independent recovery console

Stop other users of the disk before starting QEMU. To preserve the disk
as found, run `cargo xtask run --recovery` from its own worktree. Add
`--arch x86_64` for `run/disk.img` or `--arch aarch64` for
`run/aarch64/disk.img` on an interactive launch. Add `--console` to
use the text boot profile. Both profiles open the same recovery console
on screen 1. No local account file is needed for this launch.

Explicit recovery takes the xtask run lock, skips the host system refresh
and enters recovery before the ordinary storage service can start.
Programs outside xtask may ignore the lock. Pass `--recovery` directly
to `run`. It is rejected inside the `--cmdline` value.

If there is no disk, the console reports that it is unavailable. Allow
about ten seconds for device discovery and the read-only open in that case.
Holding Shift during an ordinary boot also requests recovery. Hold it
through the first 1.5 seconds after the keyboard attaches. The host
may already have refreshed `/sys` before Shift is sampled.

The console can inspect public files on a readable pool. A file must be
publicly readable through publicly searchable directories. Private homes,
service storage and historical paths under `.versions` stay inaccessible.
The [recovery menu](users/kurafs/independent-recovery.md#copy-files-to-another-disk)
can copy public folders and an authenticated owner's selected documents
to a separately attached FAT32 or Kura export disk. Private access lasts
for one selection or one copy. Browsing remains public. Administrators can
[keep or discard a trial or rewind the pool](administration/kurafs/independent-recovery.md#decide-whether-to-change-the-source).
To [reinstall the system while keeping existing data](administration/kurafs/independent-recovery.md#reinstall-from-the-running-build),
start `cargo xtask run --recovery --install-media` with the architecture
of the installed system. The second disk supplies a pinned copy of this
build. Only a current administrator can stage the new system and try it
once. Keep it explicitly after a successful login.
For a single lost file on a working system, use
[item recovery](#recover-an-item-or-a-tree).

### Browse public files

1. Wait until console 1 shows the storage result. If it says the disk is
   unavailable, stop and check which disk was attached. A missing or
   empty listing cannot establish that files are gone.
2. At **Press Enter for the recovery menu**, press Enter. Choose **Browse
   files** with the arrow keys. Read the access notice. Press Escape to
   go back or Enter to start the recovery shell.
3. Run `kura status` for the public state. Try `ls /pool/etc` to list
   configuration files. On a readable Sumi installation,
   `cat /pool/sys/etc/image` shows the system image marker. Avoid printing
   unknown files to the terminal.
4. Type `exit` to leave the shell and return to the console prompt.

See the [menu and shell from the development checks](superpowers/plans/2026-12-21-sumi-kura-stage7-qualification.md#public-browsing-in-the-guest).

### Check the pool or inspect an earlier state

Choose **Check for damage** or run `kura check` in the recovery shell.
Anyone at the console can start this read-only check. It reports progress
and a final verdict. If you press Escape in the menu before it finishes,
coverage is incomplete. A check makes no repairs.

For more detail, choose **Inspect health** or run `kura status --details`.
Enter a current administrator's name and password at the console. Both
fields stay hidden. Escape cancels. The prompt expires after two minutes.
Use **Rewind the pool** to list earlier states. Select an eligible state
and press Enter to preview it. Each report, list and preview asks for
the administrator's password again. The preview leaves the disk unchanged.
A separate confirmation and password check can apply an eligible
change. Copy current work first. A rewind can affect every user.
After a change, rescan or restart before continuing.

If Sumi cannot verify the current account record, restricted actions
stay locked. Public browsing and damage checks remain available on a
readable pool. Recovery cannot reset a password or create an account.

### Look for disks again or leave recovery

If the console reports **No pool view opened**, it cannot browse the
disk. Check the attachment before trying again. An empty view tells
you nothing about the files on the disk.

On console 1, leave the shell with `exit` and press Enter for the menu.
Choose **Look for disks again**, **Restart** or **Shut down**. The first
choice on the confirmation screen is **Cancel**. Press Down to select
the action, then Enter to confirm. Escape returns without acting.
These choices work even when Sumi cannot read the accounts. They
are unavailable if the menu has no connection back to the boot service.

Looking for disks again ends this session and discards temporary files
in `/tmp`. Wait for the new storage result before browsing again.
Recovery will ask for a restart if the old storage service cannot stop
or the source disk driver cannot confirm that earlier clients have
finished. If the screen stays blank, use Ctrl+Alt+F12 or Super+F12
to see the log. Start recovery again before
trying to read the disk. A restart can return to normal startup, which
may write to the disk.

## Inspect a stopped image

Use `cargo xtask kura-check /path/to/stopped/disk.img` on the host. Pass
the full GPT image path explicitly. Never inspect a disk while QEMU is
writing to it. A clean result tests structural consistency. It cannot
establish that an acknowledged edit survived if the entire disk is an
older, internally consistent copy.

A writable open checks block ownership across the selected commit and
older retained commits, including those from before snapshots were enabled.
It refuses conflicting owners or a reachable block marked free. Even an
older commit that becomes visible again after one ring copy fails can
prevent a writable mount. The read-only checker can still report these
conflicts when it can load the pool.

If a recognised partition refuses to open, preserve the original image
and the exact error. Do not reinitialise it or clear a maintenance record
by hand. Neither the host checker nor a rewind may bypass an uncertain
maintenance state. Use [the recovery console](#start-the-independent-recovery-console)
to see which operations are available.
