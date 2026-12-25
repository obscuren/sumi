# Files

Files is Sumi's file explorer: a window in which a person walks through folders, opens files, and
later copies, moves and deletes them. It is being built from the bottom up.

**What there is today** is `sumi-files`, a crate without a window. It knows names, places and what
is in a folder, and hears of what changes in it. It also makes new folders, renames, copies and moves,
puts things into the Trash and back, deletes for good, and can undo what it did.
It does not depend on [Kami](../kami/README.md), so that a command-line tool can use it too. `mv`
moves to another volume with it, and `cp` uses one part of it, the copy that shares its bytes. Next
to it `sumi-icons` reads the icons of files and folders from one file. No program uses that yet.

**Not there yet:** the app. On Sumi itself only New folder, deleting for good and the move for `mv`
work to their end: the others wait for a rename that never replaces.

Some words recur:

- A *place* is an absolute path without `.` and `..`.
- An *entry* is a file, a folder or something else that has a name in a folder.
- A *row* is an entry that is shown. A hidden file is an entry and may have no row.
- A *key* is a number that stands for an entry as long as it is there.

## Reading paths

Start with the page for your role.

<!-- sumi:topics:start -->

- internals · [Reading a folder that changes meanwhile](../../internals/files/reading-a-folder.md) (current)
- internals · [Changing files without losing one](../../internals/files/changing-files.md) (current)
- reference · [The icon pack](../../reference/files/icon-pack.md) (current)
- reference · [The Trash on the disk](../../reference/files/trash-format.md) (current)

<!-- sumi:topics:end -->

## Contracts and evidence

[Invariant P8](../../invariants.md) says when two answers are about the same file, D7l which row a
click is for, and D7r that what is selected in a table is there.

Decisions are in the [design of Files](../../superpowers/specs/2026-12-23-files-app-design.md).

The host tests are beside the code, in `user-std/sumi-files/src/name/tests.rs`, `place/tests.rs`,
`list/tests.rs`, `list/read/tests.rs`, `list/read/turns/tests.rs`, `watch/tests.rs` and in
`list/read/status.rs`. Those for changes are in `disk/tests.rs`, `work/tests.rs` and `work/tests/`,
and the one for memory is `user-std/sumi-files/tests/memory.rs`. Nothing of it has run in a guest yet.
