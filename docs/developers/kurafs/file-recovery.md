---
title: Recover a saved file from a script
description: Preview a selected version, create a separate copy and resolve an interrupted request.
audience: developers
subsystem: kurafs
topic: file-recovery
status: current
order: 40
verified_at: "3dbc3d6842d96126c83ae97cec460fef8557db73"
sources:
  - crates/sumi-proto/src/kura/recovery.rs
  - user-std/kurafsd/src/conn/recover.rs
  - user-std/tools/src/bin/kura/restore.rs
  - user-std/tools/src/bin/kura/client.rs
  - user-std/sumi-recovery/
  - crates/sumi-kurafs-serve/src/tree/history/recovery/
  - crates/sumi-kurafs-serve/src/tests/history.rs
  - crates/sumi-kurafs/src/recovery.rs
---

# Recover a saved file from a script

Suppose an editor user wants yesterday's text beside today's document. Use
the Sumi guest's `kura restore` command from Fude. For an application without
a command runner, offer the [interactive procedure](../../kura.md#recover-an-item-or-a-tree)
to the user. The [recovery client](../../../user-std/sumi-recovery/src/guest.rs)
is internal. Its Rust types and service messages carry no published SDK
compatibility promise.

## Choose a version

Work in a disposable directory in your own Kura home. Start with a readable
`note` that has at least one saved version and a writable parent with no
`recovered.txt`. Save any unsent editor changes first. Keep the same account
and working directory throughout.

```sh
kura restore note --list --json
```

Consume one JSON object per line. Require schema `kura.restore.v1`, a final
`end` with `complete: true` and exit 0. Stop on malformed or incomplete
output. If there are no `version` rows, offer no selection. Otherwise show
the time and label and retain the user's chosen `version.id`. Even adjacent
equal versions have distinct IDs. Bind that exact 32-character value to the
shell variable `ID` before continuing.

```sh
kura restore note --from "$ID" --preview --json
kura restore note --from "$ID" --diff --json
```

Check each command separately. Preview rows contain display data and may
report a continuation. A successful file diff runs from saved to live.
A removed line belongs to the saved side. A failed or truncated diff leaves
the comparison unresolved.

## Create a sibling

**Warning**. Ask the user before starting the copy. JSON mode suppresses
prompts and this command can create a file immediately.

```sh
kura restore note --from "$ID" --copy --to recovered.txt --json
```

Pass each argument separately when launching a process. Capture stderr
separately so you can retain the operation ID emitted before submission.
For a successful new copy require a `copied` outcome and the same terminal
checks as above. Open the reported destination. For a small synthetic text
example, compare `cat recovered.txt` with the selected text and `cat note`
with today's edits. An existing destination causes a conflict. Ask for
another unused name and review again.

## Handle missing results

If the reply is lost, bind the recorded operation ID to `OP` and query the
original source under the same identity.

```sh
kura restore note --result "$OP" --json
```

A successful lookup can return null change counts. If the operation ID or
receipt is unavailable, inspect the destination before considering another
write. Never retry automatically. On access denial, stop and let the user
choose an accessible source and destination. Respect hidden history.
For a space refusal, consult the [administration guide](../../administration/kurafs/file-recovery.md).

See the [command and record reference](../../reference/kurafs/file-recovery.md)
for exit codes, plan hashes and replacement semantics.
