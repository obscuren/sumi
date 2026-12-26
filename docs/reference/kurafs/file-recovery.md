---
title: kura restore
description: Command forms, consent, version identifiers, JSON lines, limits and recovery receipts.
audience: reference
subsystem: kurafs
topic: file-recovery
status: current
order: 40
verified_at: "9e8afe8f86ac13ead30e044f40e3f83a2b4981be"
sources:
  - user-std/kurafsd/src/conn/recover.rs
  - user-std/tools/src/bin/kura/restore.rs
  - user-std/tools/src/bin/kura/client.rs
  - user-std/sumi-recovery/src/
  - crates/sumi-proto/src/lib.rs
  - crates/sumi-proto/src/kura/recovery.rs
  - crates/sumi-kurafs-serve/src/tree/history/recovery/
  - crates/sumi-kurafs-serve/src/tests/history.rs
  - crates/sumi-kurafs/src/recovery.rs
  - crates/sumi-kurafs/src/quota.rs
---

# kura restore

This entry covers `kura restore` in a normal guest session on the
Sumi 0.1.0 development build. Machine output uses `kura.restore.v1`.
For a worked example see [scripted recovery](../../developers/kurafs/file-recovery.md).

## Invocation

```text
kura restore --help
kura restore -h
kura restore PATH
kura restore PATH --list [--json]
kura restore PATH --from ID --preview [--json]
kura restore PATH --from ID --diff [--json]
kura restore PATH --from ID --copy [--to DEST] [--yes] [--json]
kura restore PATH --from ID --replace [--expect HASH] [--yes] [--json]
kura restore PATH --from ID --merge [--expect HASH] [--yes] [--json]
kura restore PATH --result OP [--json]
```

Use one path and one action, without duplicate options. Options can precede
the path. End option processing with `--` before a leading dash, as in
`kura restore --list -- -draft`. Help must stand alone.

| Argument | Meaning |
| --- | --- |
| `PATH` | Selected source name, relative to the working directory or absolute. History follows this name across saves. Use the former path after a rename. |
| `DEST` | Unused copy destination with an existing parent. Cannot begin with a dash. Cannot be the source itself or inside that source on the same volume. |
| `ID` | Snapshot GUID from a visible `version.id`, 32 lowercase hexadecimal digits, nonzero. The numeric snapshot number is for administration. |
| `OP` | Operation ID with the same encoding, emitted on stderr before submission. |
| `HASH` | 64 lowercase hexadecimal digits from the matching mode's successful diff. A changed plan fails with conflict. |

Both path arguments must be nonempty, shorter than 1,024 bytes and free
of NUL and `.versions` components. Normalized paths, individual names and
generated destinations must also fit service limits. The caller must be
able to traverse and read the selected saved entry. The browser omits unreadable
children. Scripted folder preview can fail on an unreadable child. A recursive
action requires access to the whole selected tree.

## Actions and consent

With no options the browser requires terminal input and output.
`--list` shows current state and each visible saved member. `--preview`
shows the selected item and either file data or immediate child entries.
`--diff` compares saved to live, using minus for saved lines and plus for
live lines. A folder comparison lists effects for both modes.

**Warning.** Exact folder replacement removes every live-only entry under
the target. Review the removal list before consenting.

| Action | Effect |
| --- | --- |
| `--copy` | Create a separate item. Default sibling suffix is ` (restored YYYY-MM-DD HH-MM)` in UTC or ` (restored snapshot NUMBER)`. For files it precedes the final nonempty extension when the stem is nonempty. On collision try space plus 2 through 1000. Explicit destinations never auto-increment. |
| `--replace` | Restore in place, recreating a missing item or replacing the destination exactly. |
| `--merge` | Add missing saved entries to a live folder. Keep live-only entries, identical bytes, differing files and type conflicts in scripted use. |
| `--result` | Look up a prior operation under its selected source path. No new write. |

`--json` disables prompts. Without `--yes`, terminal writes can ask for
approval. Unattended replacement, merge and creation of missing parent
directories require `--yes`. An explicit copy with an existing parent can
write immediately. Without `--expect`, approval covers the plan computed
during this invocation. Obtain a fresh diff after a conflict. A null hash
cannot bind approval.

Displacing live entries or making any merge changes requires a protected
manual save of the caller's destination home. See
[authority and undo](../../administration/kurafs/file-recovery.md).

## JSON lines

Each stdout object has string fields `schema` and `type`. Require the schema
above, a successful terminal record and exit 0. Decimal strings carry
64-bit quantities. Sizes, charges and offsets use bytes. Times use UTC
nanoseconds. Unknown saved times are null. Metadata comprises `kind`
(`file` or `folder`), `size` (null for folders), `mtime`, and numeric
`mode`, `uid`, `gid`.

| Type | Additional fields |
| --- | --- |
| `current` | `path`, `state` (`present` with metadata or `deleted` without it). |
| `version` | `id`, `group` (first member GUID), `number`, `time`, `label`, `cut`, numeric `snapshot_kind`, metadata. |
| `entry` | Relative `path`, metadata. The selected root has an empty path and its `id` holds the selected GUID. |
| `text`, `hex`, `hunk` | Display string `data`, zero-based `line`, `direction` (`saved` or `saved_to_current`), `offset` for hex or null, `next` continuation offset or null, boolean `complete`. |
| `effect` | Relative `path`, action strings `replace` and `merge`, boolean `conflict`, `reason` such as `live_only`, `content` or `type`. |
| `outcome` | `operation`, `state`, `destination`, `commit`, `undo` GUID, `undo_number`, `time`, `manual_charge`, `changes` (created and removed counts plus `bytes`), `skipped`. Unavailable identifiers and commit can be null. Lookup returns null for `changes` and `skipped`. |
| `end` | `complete` true, `operation`, `replace_hash`, `merge_hash`. Unavailable IDs and hashes are null. |
| `error` | `complete` false, `operation` or null, string `code` and numeric `exit`. |

A bounded preview can end successfully while individual rows indicate
more data. The command starts at offset zero. A missing terminator or
incomplete comparison leaves the result unresolved.

## Result lookup

Use the original account, source volume and selected source path. Lookup
checks read and search access at the source anchor and write and search
access at the destination parent. The pool retains up to 512 receipts.
A missing receipt cannot establish failure. Check live content and saved
points before considering another write.

States are `copied`, `replaced`, `merged`, `unchanged` and `saved_only`.
An unchanged plan needs no submission. In `saved_only`, the undo save
committed without publication. Expect an error after this outcome. A
receipt is historical evidence. Check `kura snap --list` for an undo point
that may since have been removed or purged.

## Exit status

| Exit | Error code | Meaning |
| --- | --- | --- |
| 0 | — | Completed, including differences, empty history and no change |
| 2 | `usage_or_consent` | Invalid form or missing approval |
| 3 | `unavailable` | Missing or inaccessible selection or receipt |
| 4 | `conflict` | Busy, changed plan or conflicting destination |
| 5 | `insufficient_space_or_undo` | Capacity, quota or undo refusal, or a job over the [limits](#resource-limits) |
| 6 | `incomplete_or_unsupported` | Incomplete comparison or unsupported operation |
| 7 | `io` | I/O failure or saved-only outcome |
| 8 | `indeterminate` | Submission outcome unresolved |
| 130 | `cancelled` | Decision cancelled |

## Resource limits

Preview windows hold up to 64 KiB of text or 4 KiB of binary input.
File diff inspects up to 1 MiB per side with line and work limits.
Publication permits at most 4,096 create/remove actions, 8 MiB of copied
payload and 16 MiB of displaced file lengths. Folder inventory has a
2 MiB budget per tree. Metadata, quota and space checks can refuse smaller
jobs. Reduce the selected subtree and review again.
