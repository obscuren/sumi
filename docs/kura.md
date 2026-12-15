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

## Save and recover a file

Use `kura versions` and `.versions` today. Interactive `kura restore PATH`
is [planned for Stage 5 M](superpowers/specs/2026-12-15-sumi-kura-stage5-m-restore-design.md)
and is unavailable in this build.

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
automatic history. Manual saving remains available. Home retention uses
UTC buckets. Hourly snapshots last 24 hours, daily points last 14 days,
and weekly points last two calendar months. An automatic point can
cover multiple tiers. Space pressure can shorten automatic history.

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

## Inspect a stopped image

Use `cargo xtask kura-check /path/to/stopped/disk.img` on the host. Pass
the full GPT image path explicitly. Never inspect a disk while QEMU is
writing to it. A clean result tests structural consistency. It cannot
establish that an acknowledged edit survived if the entire disk is an
older, internally consistent copy.

If a recognised partition refuses to open, preserve the original image
and the exact error. Do not reinitialise it or clear a maintenance record
by hand. Neither the host checker nor a rewind may bypass an uncertain
maintenance state. Online scrub, operator repair, `kura status` and
independent rescue boot remain Stage 6 work.
