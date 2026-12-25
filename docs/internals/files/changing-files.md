---
title: Changing files without losing one
description: How sumi-files copies, moves and renames so that nothing is replaced unasked and each file is whole somewhere at every moment, and what it cannot promise.
audience: internals
subsystem: files
topic: changing-files
status: current
verified_at: "6a477209fa4c9b2d5062a237f1af1520861d3248"
order: 20
sources:
  - user-std/sumi-files/
  - user-std/tools/src/cloning.rs
  - user/sumi-rt/src/ns.rs
  - user/sumi-rt/src/file.rs
  - crates/sumi-proto/src/dir.rs
  - crates/sumi-proto/src/dir/cloning.rs
  - crates/sumi-proto/src/dir/publish.rs
  - crates/sumi-proto/src/file.rs
  - docs/superpowers/specs/2026-12-23-files-app-design.md
---

# Changing files without losing one

A person moves the folder `trip` with 2,000 pictures from an external disk into the home. That takes
minutes. Meanwhile a camera program puts one more picture into it, an editor saves another, there is
already a `trip` in the home, and then the power goes.

A program that copies everything and then deletes the source loses the new picture. One that trusts
the name `trip` writes over the folder that was there. One that deletes each file right after its
copy leaves half a folder in each place. None of these is rare, and each costs somebody a file. This
chapter shows how `sumi-files` does such work, step by step, and says where its promises end.

**Prerequisites.** Read [Reading a folder that changes meanwhile](reading-a-folder.md) first, for
places and for the identity of a file.

**After reading this chapter you should be able to:**

- say at any step of a copy or a move where the whole file is;
- say why a move to another disk is another thing than a move within one;
- say what is asked, when it is asked again, and what an answer is good for;
- name what can still go wrong, and why nothing here can help it;
- find the code and the tests that hold this.

**On Sumi itself, only New folder can work to its end today.** The others need a rename that refuses
a name that is taken, and the file protocol has none yet. Until then no file gets a new name and no
source goes, and they say `NotPossible`. A copy, and a move to another volume, find that out late:
the copy is made whole first and then taken away again. If the machine stops meanwhile, a `.part-`
is left. The rules below are tested on the Mac.

## The problem: many steps, and nobody waits

A file service does one small thing at a time: make a folder, write some bytes, give a name. Each is
whole or not there at all. But a move of a folder is thousands of them, and between any two

- the machine can stop,
- a file service can end and begin again, without the last things that it said were done,
- the disk can be full,
- the person can cancel,
- another program can change, add, rename or delete anything that it has the right to.

Nothing locks a folder for the time of a copy. So the order of the steps must be such that it is no
harm to stop after any of them, and each step must look at what is there now.

## The model: three rules

1. **Nothing is replaced** but what a person was asked about and said yes to, and that goes to the
   Trash.
2. **What was chosen is what is changed.** A request does not say "the file `/home/me/a`" but "the
   file with this identity, which was at `/home/me/a`". If another one is there by now, nothing
   happens to it.
3. **Each file is whole somewhere at every moment**, under a name that a person can find.

The second rule needs the identity that the service gives ([invariant P8](../../invariants.md)). A
file without one, such as a file that this user may not read, cannot be changed here at all.

### A name is given in one step, and only if it is free

The first rule cannot be held by looking first. Between "is there an `a`?" and "call this one `a`"
another program can make an `a`, and a plain rename takes its place without a word. Only the service
can do both in one step. So all calls that give a name (`make_folder`, `copy_file`, `copy_link`,
`rename_new`, `write_new` in `disk.rs`) answer `Exists` when something has it, and leave that alone.
The protocol of Sumi can do this for a new file and a new folder, but not yet for a rename.
`disk/service.rs` says so instead of doing it in two steps.

### A copy is made under another name

A copy is not there at once. It is made in the folder that it goes to, as
`.trip.part-5d0c2f19a7e3b846`, and gets its real name with one `rename_new` when everything has been
copied that can be. In this chapter `.trip.part-1` stands for such a name. So a file that is
half there has no real name, however the copy ends. One missing answer is enough for the copy to get
no name at all. A file that is shorter in the copy than it was in the source is taken out of it and
told.

**Half a file never has a real name**, not even if its service
[takes back](#what-a-service-can-take-back) what it did, and not if the machine stops right after.
For that the copy is brought to its disk while it still is a `.part-`, then all of it is looked for,
and only then does it get its name.

The name for the time being begins with a dot, so that it is not shown by default. It is cut so that
it has at most 255 bytes.

**No two copies ever have the same name for the time being.** The number at its end has 64 bits and
comes from the system's random source, anew for each copy. A count from 1 would cost a file: copy
`a/x` to the home, and then move `b/x` there, which has the same size. If the service ends in the
second copy and loses its last changes, the first copy is back under the name that it had before it
was `x`. With the same name for both, `run` would take it for the copy of `b/x`, give it a name, and
remove `b/x`. A clock or the number of a process is no help, as both can be the same twice.

The first number is drawn before anything is changed. If the system has none, `run` refuses the
whole copy or move, also one for which a rename would do. If a later one cannot be drawn, that item
is left. If somebody has the name all the same, another number is drawn, at most 100 times.

## Sumi's design

A `Request` goes into `run` (`work.rs`), and an `Outcome` comes out. `Disk` (`disk.rs`) is the only
way to the files. It is a trait, so that a test can bring its own disk.

### Within one volume

A volume is what one `service` number stands for. If the item and its new folder have the same one,
a move is one `rename_new`, just as a rename is. The service does it whole or not at all, and there
is nothing else to say.

### To another volume

Here two services take part, and nothing is one step for both. So a move is a copy, and then the
source goes:

```mermaid
flowchart TD
    A[Look: is it the chosen one, and the chosen folder?] --> B[Copy all of it to .trip.part-1]
    B --> C[Step 1: wait until the copy is safe on its disk]
    C --> D[Step 2: look for every file and folder in the copy]
    D -- something is missing --> X[Take the copy away. The source is whole]
    D -- all there --> E[Step 3: give the copy its real name]
    E --> F{Was something left out?}
    F -- yes --> F2[The source stays whole. Say what is missing, and where both are]
    F -- no --> G[Step 4: wait until the name is safe too]
    G --> H[Step 5: look whether the copy has its name]
    H --> K[Step 6: look at every source file and list every source folder again]
    K -- something changed --> F2
    K -- as before --> L{Was the source in the home's volume?}
    L -- yes --> I[Step 7: put it into the Trash as a whole]
    L -- no --> J[Step 7: remove it entry by entry, and look at each right before]
```

**Figure 1. A move to another volume.** Up to the name, the whole thing is in the old place. After
it, it is in both. Only then does anything go. If step 4 or 5 fails, the source stays too. A copy
ends with step 5, without step 4.

The steps are in one function, `carry` in `work/copy.rs`, and none can change its place:

- **`sync` comes first (1).** One `sync` of one copied file is enough to keep all that is there: a
  commit of Kura holds everything that was done before it. It does not say that all is still there.
- **The look at the copy comes after it (2).** What is there now, stays there. Before the `sync`, it
  could be gone again a moment later. It looks for each entry by its path, its identity and its
  mode, for a file also by its size, and in a move by its time. This is done for each copy, also for
  one from which something was left out: that is told already, and what is missing besides is not.
- **The name comes after both (3).** So what has a real name is whole, but for what is told.
- **`sync` once more (4), then a look at the name (5).** The two volumes write to their disks each
  in its own time. Without it, the removal could be on one disk and the name not yet on the other
  when the power goes. A `.part-` is not a name that a person can find. Only the name can be lost by
  now, so to look for that is enough.
- **The look at the source comes last (6).** Giving the name can wait for an answer of the person
  and a `sync` for a slow disk. What goes to the Trash goes as a whole, so all of it is looked at
  before. What is removed is looked at once more, entry by entry, each right before. An entry is
  still the same if its identity is, and for a file also its size and time. A file without a time
  counts as changed, as nobody could tell.
- **Only empty folders are removed (7).** So a file that came last stops the removal of its folder,
  and of all that hold it.

**Half a file that was removed can come back.** If a file cannot be copied to its end, its half is
removed from the copy. A service that ends can take that back. So from then on, step 2 also takes a
name that it does not know for such a half: the copy gets no name, and the reason is `Lost`. It
could be from another program, but nobody can say. And if there is no whole file in the copy that
could be brought to the disk, the half could come back even later. Then the copy gets no name
either. `left` has the item, and the files that are the reason.

**Folders alone are another case.** No service can `sync` a folder, so for a tree without a file the
steps 1 and 4 do nothing, and step 2 proves nothing about later. There step 5 looks for all of it
again, and not only for the name.

A cancel is looked at up to the name. After it the end is near, and both ways out would leave the
thing in two places.

### What a service can take back

Kura writes its changes to the disk together, every few seconds or after 64 of them. If that fails,
its service ends, and it is started again with what was last written. All that it answered with
"done" since is gone. Nobody is told, and the files that are left have the identities that they had.

What is lost is always the end of what was done: if one change is still there, so are all before it.
But a copy goes on after the restart. So it can have its last files and not those in the middle, and
a `sync` of its first file succeeds. A file can be there with all its bytes, and without the mode
and the time that it got last. Each step that trusts an earlier one was looked at for this:

| What can be taken back | What then |
| --- | --- |
| Files in the copy, a part of one, a mode or a time, or the folder that it is in | Step 2 finds it, whenever it was before that. The copy gets no name and is taken away, the source stays, and the reason is `Lost`. After step 2 none of this can be taken back any more |
| The removal of half a file from the copy | Step 2 finds it. The copy gets no name, and the reason is `Lost`. The half is not removed again, as nobody knows it for sure, and `unfinished` says where it is |
| The name of the copy | In a move step 5 finds it. In a copy it is looked for at once, and once more later. It is `Lost` and not `done` |
| Folders in a tree without a file, after step 2 | Step 5 looks for all of them under the name. If some are missing, it is `Lost`, and `both` says where the rest of the copy is |
| The name after a move within one volume | The file has its old name again. It is looked for later too |
| The removal of a source, or its way into the Trash | It is in its old place again, besides the copy. Nobody looks for that |
| A new name, but not that the old file went to the Trash for it | That is found as above. The old file gets its name back, if nothing else has it by then. If it cannot, or if that is taken back as well, `elsewhere` says where it is in the Trash |
| That a replaced file went to the Trash | The new name came later, so it is gone too. The old file is in its old place |
| A copy of folders without a file, as a whole | It is looked for later. The next copy can have got its identity and its name by then, so two copies with one identity mean that the first one is `Lost` |
| Something after the outcome | A new folder, a rename or a move within one volume can still be gone a few seconds later, as after any change to a file. Then the thing has its old name. A copy can be under its `.part-` name again. What replaced something keeps its name, as told below |

**Table 1. Changes that a restart takes back.** If a copy lost its name and is at its `.part-` place
again, it is taken away there.

*Later* is at the end of the request. A person can choose more files than there is memory for their
names, so it is also after each 1,000 items: then one `sync` makes safe what has its name so far, it
is looked for, and forgotten. If the file for the `sync` is gone, another one is taken. If none can
be brought to the disk, or if something is not there, the last 500 are kept and looked for again: a
service can take back only its last changes. An item that another one of the same request replaced
can also be in the Trash.

If something was replaced, there is one more `sync` right before the last look. Without it, a
service that ends soon after the outcome could take back the new name alone: the old file would be
in the Trash, nothing would be in its place, and nobody would be told. It has the limits of each
`sync`: it does nothing if no item has a file for it, such as a folder that was moved within its
volume, and its failure is not told.

If the later look gets no answer, or finds the disk damaged, the item is not `done` either: `left`
names it with that reason, and `elsewhere` what it replaced. After one look without an answer the
others are not asked for.

### Other volumes in the folder

What is on a third volume and only shows in the folder, a mount, does not move with it. It is left
out, and so the source stays.

### Modes and times

A copy keeps the mode, and a move also the time of files. A folder keeps its mode and **not its
time**, as no service of Sumi can set that. While a folder is filled it has mode 0700, whatever
comes later: a folder with mode 0555 could not be filled, and nobody else should look into half a
copy. The owner can always read the copy: a file gets at least 0400 and a folder 0500. The source
may belong to somebody else and be readable by others only, and then the copy would shut out the one
who made it.

### When a name is taken

For a copy and a move the person is asked: replace, keep both, or skip. A rename is not: it says
`Exists`, as the person can type another name.

- **An answer is about what was seen.** An answer can take minutes. If the thing that has the name
  changed meanwhile, the question comes again. That is not so for "keep both" and "skip" if they
  were given for all: they do nothing to the target, and a file that is written all the time would
  be asked about without an end.
- **"Replace" is not always offered.** Not for the source itself, not for a folder that holds the
  source, nor for one that holds the home, and not where there is no Trash. After "replace, for all"
  such a clash is asked about all the same, with an answer of its own for all others like it. A
  "replace" that was not offered does nothing.
- **Replaced last.** The copy is whole under its `.part-` name, then the old one goes to the Trash,
  then the copy gets its name. If that fails, or if the name is lost again before the request ends,
  the old one is brought back. If it cannot be, because somebody took its name, `elsewhere` says
  where it is.
- **A folder is replaced as a whole.** Two folders are never joined.

There is no Trash yet. `run` works with `NoBin`, which can hold nothing. So nothing is replaced, and
what is moved from the home to another volume also stays in the home.

### When something goes wrong

| What | What is left behind | The rest of the items |
| --- | --- | --- |
| Something in a folder cannot be read or copied | The copy gets its name without it. In a move the source stays whole. If a file could not be copied and no other one is in the copy, there is no copy | go on |
| Something in a folder is damaged, or the disk has an error there | The same, with the reason `Damaged`. A damaged folder is empty in the copy, or not in it. If half a file is left in the copy and cannot be removed, the copy gets no name | go on |
| The copy is not all there before it gets its name | The copy is taken away, and the source stays whole. The reason is `Lost` | go on |
| There are too many files for one step | The unfinished copy is taken away, and the source stays whole | go on |
| The disk is full | The unfinished copy is taken away, if there is room enough to remove something | are not tried |
| The person cancels | The unfinished copy is taken away | are not tried |
| The item or the target folder is another one | Nothing was changed, or the unfinished copy is taken away | go on |
| A service gives no answer during the copy | The unfinished copy gets no name. It is taken away, but for what nobody can be sure of | go on |
| A service gives no answer while the source goes | What it did nobody knows, so nothing more is removed there | go on |
| The first `sync` fails | The unfinished copy is taken away, and the source stays whole | go on, but not on a full disk |
| The second `sync`, the Trash or the first removal fails | Both, each whole | go on |
| The machine stops | An unfinished copy with its `.part-` name, or a whole one with its real name. In a move the source is there until the second one is safe | |

An unfinished copy is taken away with the same care as a source: by identity, entry by entry, and
only empty folders. What another program put into it stays, and so do its folders.

A rename whose answer is lost, or that ends with an error of the disk, is looked at once: if the new
name has this file, it was done.

`Damaged` and `NotAnswered` are two things. A service says `IO` for one bad file, and the next one
can be good, so the work goes on. A service that says nothing would have to be waited for at each
file, so that is the end of the item.

`Outcome` says what became of it:

- `done` counts the items about which there is nothing more to say.
- `left` names each other one, or what in it is missing, with the reason. Each item is in one of the
  two. After 1,000 entries only the first one of each item is added, and `more` counts the rest.
- `both` has each item that was to move and is in two places now, with both places, sorted by the
  copies. A copy can have another name, after "keep both". Without this, a move that failed at its
  end would look like one that never began. A copy of folders alone is in it too if it has its name
  and was `Lost` in part.
- `unfinished` has each `.part-` that could not be taken away.
- `elsewhere` has each replaced thing that is still in the Trash and should not be, or perhaps not.
  It is looked for once more at the very end, as its service can have brought it back to its name.

**`Lost` does not say that a file is lost.** It says that something was in its new place and is not
there any more, or not all of it. The source is where it was, or somebody renamed, moved or removed
the new file. No text for a person may say "lost".

## A worked example

`/apps/trip` is on another volume than `/home/me`. In it are `a.txt` and `b/c.txt`. The person moves
it to the home. An editor saves `c.txt` at the worst moment.

| Step | What `run` does | Where the whole `trip` is |
| --- | --- | --- |
| 1 | Make the folder `/home/me/.trip.part-1` | old place |
| 2 | Copy `a.txt` into it, set its mode and time | old place |
| 3 | Make the folder `b` in it | old place |
| 4 | Copy `b/c.txt`, set its mode and time | old place |
| 5 | Give `b` its mode, then `.trip.part-1` | old place |
| 6 | `sync` `/home/me/.trip.part-1/a.txt` | old place |
| 7 | Look for all four in the copy: they are there | old place |
| 8 | Rename `.trip.part-1` to `trip`, if that is free | both |
| 9 | `sync` `/home/me/trip/a.txt` | both |
| 10 | Look for `/home/me/trip`: it is there | both |
| 11 | Look at the whole source again: all as before | both |
| | *The editor saves `/apps/trip/b/c.txt`* | both, the old place has the newer `c.txt` |
| 12 | Look at `/apps/trip/a.txt`: as before. Remove it | new place, and the newer `c.txt` in the old |
| 13 | Look at `b/c.txt`: another size and time. It stays, and so do `b` and `trip` | new place, and the newer `c.txt` in the old |

**Table 2. A move that is disturbed.** Only the steps that change something are listed in full,
besides the looks that decide.

The outcome has `done: 0` and one entry in `left`: `/apps/trip/b/c.txt`, `Changed`. In `both` are
`/apps/trip` and `/home/me/trip`. The person has the whole folder in the home, with `c.txt` as it
was when it was copied, and the newer `c.txt` where the editor saved it. Nothing is lost, and the
report says where to look.

If the editor had saved before step 11, nothing at all would have been removed.

## What it does not promise

These are the limits. Each comes from something that a file service cannot do today.

- **Between the last look and the step itself.** The steps go by name. In the short time between
  looking at a file and removing it, another program can put another file under that name, and that
  one is removed. The same is possible for the empty folder. It takes a request "remove this name if
  it is this file" to close this. A rename has the same gap: another file under the old name gets
  the new name. It is not lost.
- **While a large folder is looked at for the last time.** Before a folder goes to the Trash, each
  entry is looked at, one after the other. What comes into a part that was looked at already, before
  the last one was, goes to the Trash with the rest. It is whole there, but nobody is told.
- **A program that has the source open.** What it writes after the last look, into a file that is
  then removed, is gone with the file.
- **A change without a sign.** One that leaves the size and the time as they were is not seen.
- **A copy of a file that is being written** can have a part from before and a part from after. If
  it is longer than the file was, as with a log, it is kept and told as `Changed`. In a move the
  look at the source finds it by the time, and the source stays. In a plain copy it is not told.
- **Folders alone are not made safe.** If a folder without any file moves to another volume and the
  power goes in the next seconds, both can be gone. That costs the names of empty folders. If it is
  copied, the copy can have its name for a moment while folders are missing in it.
- **What was left out is told at the end.** If the machine stops before, a copy can have its name
  without a file that could not be read, and nobody heard of that.
- **More than 1,000 folders without a file beside them, moved within one volume.** There is nothing
  to `sync`. A service that takes back what it did with more than the last 500 of them would do so
  untold. Kura writes after 64 changes.
- **What went back from the Trash** can go there once more, if its service ends in the seconds after
  the request.
- **An identity that is given again.** After a restart a service can give a new file the identity of
  one that it lost. For somebody who chose the lost one, the new one under the same name is the one.
  Both were made in the last seconds.
- **The copy can be changed too.** If another program removes or writes a file in the `.part-`
  before the look at it, that is told as `Lost`, and the copy is taken away. What that program wrote
  goes with it, if the size is the same. After that look the copy is a file like any other.
- **A copy that loses its name after the end.** If its service ends in the seconds after the
  request, a copy can be back under its `.part-` name, whole and untold. One that was taken away can
  come back as well, also if its service ends during the request. A move removes its source
  only when the name is safe, so there this can be only with folders without a file, and on `/tmp`.
- **A folder that replaced something, if it has no file or was moved within its volume.** Then `run`
  knows no file in it to `sync`, and its new name is not safe. If its service ends in the seconds
  after the request, that name can be gone and what it replaced still in the Trash.
- **What the machine leaves when it stops.** A `.trip.part-1` stays, and nothing clears it away by
  itself: nobody can know that it is not in use. The same is so if the target folder was exchanged
  under it, or if its service gives no answer. If `run` comes to its end, it is in `unfinished`.
- **`/tmp` is memory.** Its service says at once that a `sync` is done. What is moved there from
  another volume is gone with the power, or if its service ends, as anything in `/tmp`.
- **Folders in the source that this user may not write** stay in a move to another volume, with what
  is in them, and are in `left`. Their copy is whole.
- **Names as bytes.** `Trip` and `trip` are two names, and so are two ways to write one `é`. Neither
  replaces the other.
- **Long paths.** The name of the unfinished copy is longer than the real one. In a very deep folder
  a path can so be too long for a while, and what is below is left out, with the reason `TooLong`.
- **A silent service** has 10 seconds for each answer, and 60 for `sync`. In a folder each file is
  asked for itself. Cancel is looked at between them, but not while one is waited for.

## Cost

A copy needs the bytes once. Kura can share them between two files of one pool (`clone.rs`), and
then a copy costs no room but for its entries. Each look is one question to a service:

| | Looks at each entry of the source | of the copy |
| --- | --- | --- |
| Copy | 1 | 2: when it is made, and after `sync` |
| Move from the home to another volume | 2: before the copy, and before it goes | 2: when it is made, and after the first `sync` |
| Move from elsewhere to another volume | 3: also right before it is removed | 2: the same |

**Table 3. How often each entry is looked at.** Each folder is listed as often as that, but for the
first look at the copy. Of a tree without a file each entry of the copy is looked at once more.
Besides, there is one `sync` for each item that is copied, two for one that moves, and one at the
end if something was replaced. Each can take as long as the disk needs to write the copy down.

### Very many files

A project with what was built of it can have more than 100,000 files, and Files is to have 22 MiB in
all. So `run` keeps no list of what it copied (`work/tree.rs`). It keeps

- **a mark of 8 bytes for each entry**, one for the source and one for the copy. A mark is made from
  the identity of the folder, the name, the identity, the size and the time. To ask "is this one of
  those that were copied, just as it was?" is to look for its mark. A folder has a second mark with
  the number of its entries, so that one that is missing is noticed without its name. In the copy it
  has the modes and times of all of them too, added up to one number;
- **the names in the folders that are open**: those from the first folder down to where it is now.

Two different entries could have the same mark by chance. With the most marks that there can be,
that happens in one of about 10^14 looks. The key is another one for each copy, so nobody can
prepare names for it.

**The items that got their names** are kept in mind too, but about 1,000 of them at most.

Marks and names have a fixed limit that is looked at before memory is taken: 229,376 marks, and
4 MiB for the names, with 8 bytes more for each name. Above it, the item is left with the reason
`TooMany`, its copy is taken away, and its source stays whole.

| What is moved, to another volume if nothing else is said | Most memory that `run` had |
| --- | --- |
| 200 folders with 999 files each, 200,000 entries | 5.7 MiB |
| 50,000 files in one folder | 3.0 MiB |
| 100,000 files in one folder | 6.0 MiB |
| 144,000 files in one folder, near both limits | 10.9 MiB |
| 400,000 files in 400 folders: refused | 5.7 MiB |
| 500,000 files in one folder: refused | 6.4 MiB |
| 100,000 files that were chosen one by one, moved within a volume or copied, also if no `sync` succeeds | 0.3 MiB |

**Table 4. Measured on the Mac** with an allocator that counts, and names of 21 bytes. Where
something grows, its old and its new place both count. `tests/memory.rs` holds a limit of 12 MiB for
the one near both limits, of 1 MiB for the chosen files, and of 8 MiB for the others. The request
itself, with a path for each item, comes on top, and so does the outcome: if none of 100,000 chosen
files can go from its old place, `both` makes 16 MiB of it. While `run` works, `both` is a map by
the place of the copy, so that taking one out needs no walk through all.

## Other ways that were not taken

- **To look, and then to rename.** It is right nearly always. The rest costs somebody a file.
- **To remove each file as soon as it is copied.** It needs less room. But when it is stopped, half
  a folder is here and half there, and the person has to put it together.
- **To compare the bytes after the copy.** It finds a bad disk and not a program that writes. It
  doubles the reading.
- **To join two folders of one name.** It means one question for each file in them, and an undo that
  has to take them apart again.
- **To clear away old `.part-` files.** One could be of a copy that is still running in another
  program.

## Where to find it

| What | Code | Tests |
| --- | --- | --- |
| What a disk must do | `disk.rs`: `Disk` | `the_disk_in_memory_keeps_its_word`, `the_disk_of_the_mac_keeps_its_word`: the same test on both |
| Requests, questions, names | `work.rs`: `run`, `name_in`, `give_name` | `no_change_ever_replaces_a_name`, `a_clash_is_asked_again_if_the_target_changed`, `another_file_under_the_same_name_is_left_alone` |
| The name for the time being | `work/copy.rs`: `part`, `number` | `a_copy_that_comes_back_is_not_taken_for_the_next_one`: two requests with files of one size, and a restart before each step. `without_random_numbers_nothing_is_begun`, `of_two_files_that_look_the_same_none_is_taken_for_the_other` |
| An identity that is given again | `work.rs`: `given_again` | `a_copy_whose_identity_is_given_again_is_told` |
| Copy and move | `work/copy.rs`: `carry`, `copy_whole`, `look_again`, `put_away` | `a_file_added_deep_in_the_source_during_the_move_survives`, `a_failed_sync_keeps_the_source`, `the_copy_is_safe_before_it_has_its_name_and_the_source_goes_last` |
| Half a file has no real name | `work/copy.rs`: `make_safe`, `all_there` | `half_a_file_has_no_real_name_after_any_restart_and_any_stop`: a restart before each step, and a stop before each later one. `a_mode_or_a_time_that_went_again_gets_no_name`, `a_hole_is_told_also_if_something_was_left_out_before` |
| A damaged disk | `list/read/status.rs`: `trouble` | `a_damaged_file_is_left_out_and_the_rest_goes_on`, `a_damaged_folder_is_left_out_and_the_rest_goes_on`, `half_a_file_that_stays_is_the_end_of_the_item` |
| A stop at any moment | | `after_a_stop_at_any_step_every_file_is_still_somewhere`: each request, stopped after its first step, its second, and so on to the end |
| A service that takes back what it did | `work/copy.rs`: `all_there`, `has_name`; `work.rs`: `still_there`, `settle` | `a_service_that_loses_its_last_changes_costs_no_file`: each request, with a restart before each step. `a_copy_that_is_done_is_there_in_the_end`, `names_that_are_lost_are_told_among_very_many` |
| What was replaced comes back | `work.rs`: `give_back`, `not_there` | `what_was_replaced_comes_back_if_the_new_name_is_lost`, `what_was_replaced_is_never_in_the_trash_alone_and_untold`: a restart at any two steps, `what_went_back_after_all_is_not_told`, `what_replaced_something_keeps_its_name_after_the_end`, `what_was_replaced_does_not_come_back_over_something_else`, `a_sync_that_fails_makes_nothing_safe` |
| An answer that is lost | `work.rs`: `give` | `an_answer_that_is_lost_after_the_deed_costs_nothing_and_is_told`, `a_copy_with_half_a_file_gets_no_name` |
| A source that changes | `work/tree.rs`: `Marks` | `a_source_that_changed_during_the_copy_stays_whole`, `a_file_changed_while_the_source_is_removed_survives`, `a_source_that_changed_before_it_goes_to_the_trash_stays` |
| Very many files | `work/tree.rs`: `Marks`, `Names`, `Walk` | `a_move_of_very_many_files_needs_little_memory`, `too_many_files_are_told_before_there_is_no_memory` |
| What is told | `work.rs`: `Outcome` | `what_is_in_two_places_is_told_with_both`, `a_long_report_has_an_end` |
| Everything at once | `work/tests/walk.rs` | `nothing_is_lost_or_replaced_whatever_happens`: folders and requests by chance, while another program changes files, services end, answers are lost, and at last the power goes |
| The example above | | `the_example_in_the_documentation_is_so` |
| A copy that shares its bytes | `clone.rs`: `share` | `cp_only_falls_back_on_explicitly_unsupported_copies` |

`cp` and `mv` in the terminal use `share` too, and else have their own code and their own rules.
`mv` replaces.

The tests run on a Mac, on a disk in memory and in a real folder. The code that asks a service of
Sumi (`disk/service.rs`) is only compiled so far, for both architectures. It has not run in a guest.

**To try it yourself**, from the root of the repository. The number is how many times the last kind
of test begins with new folders:

```sh
SUMI_FILES_WALKS=30000 cargo test --manifest-path user-std/Cargo.toml -p sumi-files
```

That such a run finds nothing proves nothing about the order of the steps. The tests that stop,
restart or change something before each single step do that.

**Further reading.** [The design of Files](../../superpowers/specs/2026-12-23-files-app-design.md)
has the decisions behind the questions and the Trash.
