---
title: Get an earlier copy of a file
description: Find lost text in a saved version of note and keep today's edits beside it.
audience: users
subsystem: kurafs
topic: file-recovery
status: current
order: 40
verified_at: "3dbc3d6842d96126c83ae97cec460fef8557db73"
sources:
  - user-std/tools/src/bin/kura/restore.rs
  - user-std/tools/src/bin/kura/browser.rs
  - user-std/tools/src/bin/kura/client.rs
  - user-std/sumi-recovery/src/
  - crates/sumi-kurafs-serve/src/tree/history/recovery/
  - crates/sumi-kurafs/src/recovery.rs
  - user-std/kurafsd/src/conn/recover.rs
---

# Get an earlier copy of a file

You deleted a paragraph from `note` but want to keep the rest of today's
work. **Restore as a copy** puts the earlier file beside the current one.
You can then copy just the missing paragraph into your document.

Save your open edits first. You need a version saved by Kura before the
paragraph disappeared and permission to create a file in the same folder.
These screenshots use sample text in a test account on Sumi build
`3dbc3d68` for ARM64.

## Find the missing text

1. Open Terminal and go to the folder where you kept `note`. Run the
   following command. For another file, replace `note` with its name.
   Put quotes around names with spaces, as in `kura restore "trip notes"`.

   ```sh
   kura restore note
   ```

2. Use **Up** and **Down** to select a previous version. Check the preview.
   **Right** expands matching versions. If you renamed the file, try
   its old name. If no version appears, press **Q** to leave.

![The selected sample version of note shows the word original.](assets/history.png)

**Figure 1. Find a version.** The current file is 8 bytes. The selected
9-byte version contains the earlier text.

3. Press **D** to compare. A minus marks saved text and a plus marks
   today's text. Press **R** to see your choices.

![Restore options with Restore as a copy highlighted.](assets/menu.png)

**Figure 2. Choose a separate copy.** Leave the first option selected
and press **Enter**.

## Check the name before confirming

Check that the review says **Copy** and shows a new filename. For this
file, look for **1 create** and **0 remove**. If the destination or
changes surprise you, press **Esc** to leave the review.

![The review shows a new name ending in restored 2026-12-20 22-36 and zero removals.](assets/review.png)

**Figure 3. Check what will change.** The filename uses UTC, so the hour
can differ from the local time in the list. If the name is taken, Kura
can add a number. Use the actual name on your screen.

Press **Enter** to continue. The next screen starts on **Cancel**.

![Cancel is selected above Confirm restore.](assets/confirm.png)

**Figure 4. The last choice.** To go ahead, press **Down** to select
**Confirm restore**, then **Enter**. Wait for the result.

To stop instead, press **Enter** while **Cancel** is selected. Nothing
is copied. Press **Q** to leave or **C** to review a copy again.

![The comparison shows minus original, plus changed and the message Cancelled.](assets/cancel.png)

**Figure 5. After cancelling.** The comparison remains open. In this
example we pressed **C** and confirmed a fresh review.

## Inspect both files

Look for `copied` and the new path. Open both files in your editor. For
plain text you can also use these commands, replacing the second name
with yours. Keep the quotes around the full name. Skip the
`echo` commands in the screenshot. We used those to create test data and
they would overwrite your file.

```sh
cat note
cat "note (restored 2026-12-20 22-36)"
```

![Terminal reports copied, then displays changed for note and original for the new file.](assets/contents.png)

**Figure 6. Both versions are available.** Today's file still says
`changed`. Its new neighbor says `original`. Keep both until you've
checked the recovered text. If the command stopped without a clear
result, check the folder and keep the operation ID for
[help checking the outcome](../../reference/kurafs/file-recovery.md#result-lookup)
before trying again.

## If you are recovering a folder

**Warning.** Exact folder replacement removes everything under the
destination that exists only in today's version. That includes new files
you created since the save. Choose **Restore in place** only if you
intend those removals. For a separate folder, choose **Restore as a copy**.

If Kura cannot save a way back, stop. Check space and permissions before
trying a copy. See [getting help with recovery](../../administration/kurafs/file-recovery.md).
