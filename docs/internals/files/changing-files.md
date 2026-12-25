---
title: Changing files without losing one
description: How sumi-files copies, moves, renames, deletes and undoes so that nothing is replaced unasked and each file is whole somewhere at every moment, and what it cannot promise.
audience: internals
subsystem: files
topic: changing-files
status: current
verified_at: "6a477209fa4c9b2d5062a237f1af1520861d3248"
order: 20
sources:
  - user-std/sumi-files/
  - user-std/tools/src/cloning.rs
  - user-std/tools/src/moving.rs
  - user-std/tools/src/moving/
  - user-std/tools/src/bin/mv.rs
  - user/testprogs/files/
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
- say what goes to the Trash, what comes back from it, and what an undo does and refuses;
- name what can still go wrong, and why nothing here can help it;
- find the code and the tests that hold this.

**On Sumi itself, only New folder and the two requests that delete for good can work to their end
today.** The others need a rename that refuses a name that is taken, and the file protocol has none
yet. Until then no file gets a new name, nothing goes to the Trash and no source goes, and they say
`NotPossible`. A copy, and a move to another volume, find that out late:
the copy is made whole first and then taken away again. If the machine stops meanwhile, a `.part-`
is left. The rules below are tested on the Mac. The terminal's `mv` uses the same steps, but
[with a rename that replaces](#the-same-steps-for-mv), and that one Sumi has.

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

1. **Nothing is replaced or deleted unasked.** What a person says may be replaced goes to the Trash.
   For good goes only what a person was asked about.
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
    L -- yes --> I[Step 7: put it into the Trash as a whole, and look at all of it once more]
    I -- something changed --> F2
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
  before, and once more when it is there. What is removed is looked at once more, entry by entry,
  each right before. An entry is
  still the same if its identity is, and for a file also its size and time. A file without a time
  counts as changed, as nobody could tell.
- **What is in the Trash stays as it is (7).** While a large folder is looked at, something can come
  into a part that was looked at already. In the Trash no program finds the folder under its old
  path any more, so the look there is the last word. If something is different, the folder goes back
  to its place.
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
in the Trash, nothing would be in its place, and nobody would be told. If no item has a file for it,
or none can be brought to the disk, it takes the old file in the Trash, or the
[record](../../reference/files/trash-format.md#the-record) beside it if that is a folder. Both are
on the same volume, so either of them keeps all that was done before it. If that fails too, nobody
is told: the outcome is right at that moment. Then a loss of power in the next seconds does the same
as the end of the service.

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

"Replace" was said about a file as it was then. So it is looked at in the Trash too: if somebody
wrote into it at the last moment, it comes back, and the question comes again.

### To the Trash and back

The Trash is the folder `.trash` in the home. Its format and the order of its steps are in
[The Trash on the disk](../../reference/files/trash-format.md). Only what is on the volume of the
home can go there: a move to another volume is a copy, and a copy of a large folder is no way to
delete it.

- **What cannot go there stays.** `run` never makes "for good" out of "to the Trash". The reason is
  `NotPossible`, or `Full` if there is no room for the record. Then the app can ask, and send
  `Delete`.
- **`put` looks at what it moved.** The way to the Trash goes by name, like each rename. If another
  file had the name by then, that goes back, and the answer is `Changed`. If its name is taken by
  then, it stays in the Trash, and `elsewhere` says where.
- **After an error the item is where it was**, and the folder and the record that were made for it
  are taken away.
- **Put back never replaces.** If the old name is taken, the item stays in the Trash and `left` says
  `Exists`. If its old folder is gone, or no good record says where it was, it goes to the home, and
  `elsewhere` says so. Of many things a folder comes first, and then what was in it.
- **What Files did not put there is left alone.** A link, a file that is no record, and what another
  volume shows in `.trash` are never followed, shown or deleted.
- **A silent service is not asked again.** After an item that got no answer, `run` leaves the other
  items of the same volume with `NotAnswered` at once, as each question takes 10 seconds. Items of
  another volume go on. This holds for the five requests of the Trash and of undo. `run` does not
  look who was silent: if it was another volume, such as that of the old place, more is left than
  has to be. Nothing is lost by that, and the person can try again.
- **Nothing else changes the Trash.** No other request takes something out of it, puts something
  into it, or gives something its name. The reason is `Protected`. The same is so for the home and
  what holds it: they are not renamed, moved or deleted.

### Deleting for good

`Delete` is for what has no Trash, `DeleteTrashed` for what is in it. Nothing in `sumi-files` asks a
person. **Who sends one of these has asked about just the items in the request.** "Empty the Trash"
is `DeleteTrashed` with all that was in the Trash when the question was shown. What came later is
not in the list, and stays.

An item is known by its identity, and each entry is looked at right before it is removed. What
another volume shows in the folder stays, and so do the folders around it. A folder that its owner
may not change is opened for that, as the person said that all of it may go. If a new file comes
into a folder, that stays with its folder, and `left` has the reason `Changed`. A cancel is looked
at before each entry. What is gone by then is gone.

If a service gives no answer, nothing more of that item is removed, and `left` has the item itself:
nobody knows how much of it is there.

### Undo

`Outcome::step` has what a request did, thing by thing, in the order in which it happened. `Undo`
takes it back from the end to the beginning.

| What was done | How it is undone |
| --- | --- |
| `Made`: a new folder or a copy | It goes to the Trash, and is not deleted |
| `Renamed`: a rename, or a move within one volume | It gets its old name in its old folder |
| `Trashed`: it was deleted or replaced, or was the source of a move | It comes back from the Trash |

**Table 2. How each thing is undone.** A copy that replaced a file has two of these, `Trashed` and
`Made`. So the undo puts the copy into the Trash first, and then the old file has its name again.

**An undo looks first, too.** Each thing is refused by itself, and the others are done all the same:

- A copy must be what was made: the same identity, size and time. If the person wrote into it since,
  that is not put out of sight. The reason is `Changed`. A new folder counts as unchanged if it is
  empty: if something was in it and is out again, only its time is another one.
- A file that got another name must be unchanged too. A folder may have changed: it takes all that
  is in it along.
- What is deep in a copied folder is not looked at. If a file was added there, it goes to the Trash
  with the folder.
- If the old name is taken, the reason is `Exists`, and `Gone` if the old folder is not there. An
  undo does not take the home instead, as put back does.

**A move to another volume is undone by half.** The source comes back from the Trash. The copy has
no Trash on its volume, so it stays, and `left` says so with `NotPossible`. The person has both
then.

**A thing that is in two places was only copied.** If a move left its source because that changed,
the undo takes away the copy, and the step is called a copy.

**Some things have no undo**, and then `step` is `None` or does not have them: a copy or a new
folder on a volume without a Trash, a move whose source was removed for good, and everything that
was deleted for good. If a file was replaced by such a move, it stays in the Trash, and the person
can put it back by hand. Put back and Undo have no step either, so nothing is done a second time.

`Steps` keeps the last 20 steps in memory, for as long as the app runs. More than that nobody finds
their way in. All steps together have at most 4 MiB, as Files is to have 22 MiB in all, and older
ones go first.

**A very large request has no undo, and one knows that before.** `undo::has_room` counts what a
request can need at most: two notes for each item that is copied or moved, one for an item that goes
to the Trash, and their paths. `run` counts in the same way before its first change. If that is more
than 4 MiB, it keeps nothing, as to undo half of a request would be worse than nothing. So an app
can ask `has_room` first and tell the person. With paths of 60 bytes there is room for about 13,000
items that are copied or moved, and for more than 30,000 that go to the Trash. A folder is one item,
whatever is in it. Whether there is a Trash is another question: `trash::state` has the answer.

### The same steps for `mv`

`mv` in the terminal first tries a plain rename. If the service says that the target is on another
volume, `mv` hands the move to `run`, with one item. So it has the same order of steps, the same
looks, and the same limits as told below. But people and scripts know `mv` as a tool that replaces
a file without a question, and it has no Trash. `run` replaces nothing without both.

`Target` in `tools/src/moving.rs` is a `Disk` that stands between the two. It passes each call on to
the real one, and changes three things:

- **The new name looks free** until the copy has got it. So `run` has no question to ask.
- **`rename_new` to that name is a plain rename.** The file that had the name is replaced in one
  step, by a copy that is whole and safe on its disk. Up to that step the old file is untouched.
- **The home is the target folder, and it has no Trash.** `run` puts what goes from the volume of the
  home into the Trash. Nothing that `mv` moves this way is on the volume of the target, so each source
  is looked at once more and removed. `run` also asks for the Trash before it copies, to know whether
  the copy could be undone. `Target` answers that there is none, and does not ask the disk. So a
  `.trash` in the target folder is not looked at or changed, also if that is the real home.

The new name need not be the one that the source had. `run` knows only names that stay the same, so
`Target` shows it the old name in the new folder, and means the new one. For this it shows the new
folder at a place of its own. No path of the source is ever in there, also if the source is on a
volume that shows somewhere below the new folder.

Two things about files are for `mv` alone:

- **A single file that changed during the copy gets no copy.** `Target` looks at it once more right
  before the rename. The copy can have a part from before and one from after, and must not take the
  place of a good file. In a folder such a file is kept and told, as in Files: there nothing is
  replaced by it. If that last look itself fails, the rename goes on. The source then stays, and
  `mv` says so, but the new name can hold such a mixed copy, also in place of an older file.
- **A file whose time is 0 can be moved.** Files out of an archive often have it, and
  `touch -d @0` sets it. For `run` it means that the service knows no time, so that nobody could see
  a change, and it never takes such a source away. `Target` shows it another time, one that no file
  can have, and sets 0 on the copy. When `run` looks at the source again after the copy, `Target`
  compares the contents of both. A comparison of a large file takes long, so there is one more look
  after it, for the size and for a time that is not 0 any more. All this is done twice for each such
  file, as every entry is looked at twice then, and the comparison once more before the rename for a
  single file.

`mv` replaces what a rename within one volume replaces: a file by a file, and an empty folder by a
folder. A folder with something in it is refused with `not empty`, a folder is not put in the place
of a file, nor a file in that of a folder. This is looked at before anything is copied, and the
service looks again when it gives the name. A volume itself, such as `/tmp`, is not moved: it could
be emptied, but not taken away. If the folder that shows it cannot be looked at, nothing is moved
either.

What stays where it was is told, and `mv` ends with 1:

```text
mv: trip/b/c.txt: changed while it was moved, or its copy is not whole
mv: trip: not moved completely, what was copied is at /home/me/trip and some of it can be only there: compare before you remove anything
```

If something goes wrong after the copy got its name, the last line says where it is. There are two
such lines, and at most one of them comes:

| When | The line |
| --- | --- |
| Something of the source stayed, or could not be looked at, and the copy is there or cannot be looked at | `not moved completely, what was copied is at /home/me/trip and some of it can be only there: compare before you remove anything` |
| All went well, and then the last look at the copy fails, for example because its service is silent, the disk has an error or it is refused | `what was copied went to /home/me/trip and can be only there now: look there before you remove anything` |

In the second case the source is nearly always gone. If the last look finds that the copy is not there,
the line is `the copy is not all there any more`, with the path where it was.

`mv` never says to remove one of the two. A part of the source can be gone already: removed by `mv`
itself, or by another program, which `mv` does not hear of. Then the copy is the only place where it
is.

One case has no such line, as nobody can know: the answer to the rename is lost, and the look for the
copy fails too. Then `mv` says only that the target does not answer, or has an error, and the copy can
have its name or not. It can also name a `.part-` that is not there: that is the name before the
rename, and nobody could look. If the target does not answer, look there yourself.

What to do after the first line: compare the two folders, and move by hand what is missing in the new one, or is
older there. A second `mv trip /home/me` does not help, as it is refused with `not empty`. A single
file is different: a second try replaces the copy with what the source is now. So compare first there
too.

Two disks take part, and a person should learn which of them has the fault. `run` names only the
entry of the source. So `Target` notes for each call that fails which side it was for, and the line has the
path of that side. If the disk of the home is full, it is `mv: /home/me/trip: no space`. A copy of a
file is for both sides. After one that failed, `Target` looks once more at the source and at the
folder of the copy. If that does not say which it is, the line says so: `a disk has an error, here or
at /home/me/trip/b/c.txt`.

One case cannot be told apart. If a copy has fewer bytes than its source had, the source can have
changed, or the file service of the target ended and lost the last bytes. `run` says `Changed` for
both. So does this line: `changed while it was moved, or its copy is not whole`. This can happen with
a single file too.

If `mv` is stopped or the power goes, a `.part-` can be left in the target folder. After the rename
`mv` does not name one any more. So if the service of the target ends then and takes the rename back,
a `.part-` can be left untold. The source is whole then.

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
| Something cannot go to the Trash | It stays where it is | go on, but not on a full disk |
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
- `elsewhere` has each thing that is not where one would look for it. That is a thing in the Trash
  that should not be there, or perhaps not: it was replaced, or went there by mistake, or it is the
  source of a move and changed. And it is what was put back into the home and not to its old place.
  Each is looked for once more at the very end, as its service can have brought it back to its name.
- `step` has what can be undone.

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

**Table 3. A move that is disturbed.** Only the steps that change something are listed in full,
besides the looks that decide.

The outcome has `done: 0` and one entry in `left`: `/apps/trip/b/c.txt`, `Changed`. In `both` are
`/apps/trip` and `/home/me/trip`. The person has the whole folder in the home, with `c.txt` as it
was when it was copied, and the newer `c.txt` where the editor saved it. Nothing is lost, and the
report says where to look.

If the editor had saved before step 11, nothing at all would have been removed.

## What it does not promise

These are the limits. Each comes from something that a file service cannot do today.

- **Between the last look and the removal.** The steps go by name. In the short time between looking
  at a file and removing it, another program can put another file under that name, and that one is
  gone for good. The same is possible for an empty folder. This can be in a move from a volume
  without a Trash, in `Delete` and `DeleteTrashed`, and when a copy that is not finished is taken
  away. If a service ends in that moment and brings back an older file under the name, that one
  goes. It takes a request "remove this name only if it is this exact file" to close this, and the
  services have none yet.
- **Between the last look and a rename.** Another file under the old name gets the new name. It is
  not lost. On the way to the Trash this is seen, and it goes back. If the service then ends and
  loses that step, the file is in the Trash only, and the result does not say so. This has to
  change before a program offers the Trash.
- **In the Trash a program can still write.** One that had a file open before the folder went there
  can write into it after the last look. What it wrote is in the Trash, and nobody is told.
- **A program that has the source open.** What it writes after the last look, into a file that is
  then removed, is gone with the file.
- **A change without a sign.** One that leaves the size and the time as they were is not seen. For a
  file with the time 0, `mv` compares the contents too. There such a change is missed only if it
  comes to a part that the last comparison has read already. For a large file that is not a short
  time. But whoever writes has to leave the size as it was and set the time to 0 again, or the
  service has to know no time at all.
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
- **What replaced something, if nothing can be brought to the disk.** If each `sync` fails, the new
  name is not safe. If the service ends in the seconds after the request, or the power goes, that
  name can be gone and what it replaced still in the Trash. Nobody is told.
- **What was deleted can be there again.** If a service ends, it can take back the last removals,
  also if the item counted as `done`. It costs no file. The window shows it again.
- **What went to the Trash, or came out of it,** can be back in its old place if a service ends in
  the seconds after the request. If it ends in the middle of it, the way is taken back and told as
  `Lost`, or the record is written again.
- **A folder that was opened to delete what is in it** and could not go after all can keep the mode
  0700. Before, its owner could not change it.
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
| Move from the home to another volume | 3: before the copy, before it goes, and in the Trash | 2: when it is made, and after the first `sync` |
| Move from elsewhere to another volume | 3: also right before it is removed | 2: the same |

**Table 4. How often each entry is looked at.** Each folder is listed as often as that, but for the
first look at the copy. Of a tree without a file each entry of the copy is looked at once more.
Besides, there is one `sync` for each item that is copied, two for one that moves, and one at the
end if something was replaced. Each can take as long as the disk needs to write the copy down.

To the Trash, each item needs about ten questions, however much is in it. To delete a file that is
there needs eleven.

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
| 100,000 files that were chosen one by one and copied to a volume without a Trash | 0.3 MiB |
| The same, moved within a volume, also if no `sync` succeeds. There is no undo | 0.3 MiB |
| 10,000 files that were chosen one by one, moved within a volume. Nearly all of it is for the undo | 2.7 MiB |

**Table 5. Measured on the Mac** with an allocator that counts, and names of 21 bytes. Where
something grows, its old and its new place both count. `tests/memory.rs` holds a limit of 12 MiB
for the one near both limits, of 1 MiB for 100,000 chosen files and 6 MiB for 10,000 with an undo,
and of 8 MiB for the others. The request itself, with a path for each item, comes on top, and so
does the outcome: if none of 100,000 chosen files can go from its old place, `both` makes 16 MiB of
it. While `run` works, `both` is a map by the place of the copy, so that taking one out needs no
walk through all.

## Other ways that were not taken

- **To look, and then to rename.** It is right nearly always. The rest costs somebody a file.
- **To remove each file as soon as it is copied.** It needs less room. But when it is stopped, half
  a folder is here and half there, and the person has to put it together.
- **To compare the bytes after the copy.** It finds a bad disk and not a program that writes. It
  doubles the reading.
- **To join two folders of one name.** It means one question for each file in them, and an undo that
  has to take them apart again.
- **To count the things in the Trash from 1.** The number is free again when the Trash is empty.
  Then an old record, or an old request, would mean another thing. Random numbers need no list of
  what was used.
- **To write the record after the thing went.** A stop between the two would lose the path. Now it
  can only leave a record without a thing, and that is not shown.
- **To delete a copy when it is undone.** Somebody could have written into it a moment ago. In the
  Trash it does no harm.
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
| What is not from Files, and silence | `work/trash.rs`: `open`, `recorded`; `work.rs`: `asking` | `a_link_in_the_trash_leads_nowhere`, `what_a_person_put_into_the_trash_folder_is_not_deleted_unasked`, `a_record_stays_as_long_as_its_item`, `a_silent_service_is_not_asked_again_for_each_item`, `a_cancel_is_heard_before_the_next_item` |
| Into the Trash | `work/trash.rs`: `put`, `make_number`, `what_went` | `another_file_that_went_instead_goes_back`, `it_is_in_its_place_or_in_the_trash_whenever_its_service_ends`, `what_cannot_go_to_the_trash_is_never_deleted_without_a_question`, `a_full_disk_says_so_and_moves_nothing`, `a_trash_that_somebody_empties_meanwhile_takes_it_all_the_same` |
| Out of the Trash | `work/trash.rs`: `back`, `put_back`, `sweep` | `an_old_record_is_never_used_for_another_item`: a stop after each step, and then another item. `put_back_does_not_replace_what_came_since`, `a_damaged_record_ends_nothing`: each byte of a record changed |
| The last look at a source is in the Trash | `work/copy.rs`: `trash_source` | `what_comes_into_the_source_at_the_last_look_brings_it_back`, `a_source_that_cannot_come_back_is_told_where_it_is` |
| What replaced something is safe | `work.rs`: `sync_named`; `work/trash.rs`: `keep` | `what_was_replaced_is_safe_also_if_nothing_else_can_be` |
| Deleting for good | `work/remove.rs` | `only_what_was_named_goes_for_good`, `another_file_is_not_deleted`, `empty_leaves_what_came_after_the_question` |
| Undo | `work/undo.rs` | `undo_brings_everything_back`, `undo_refuses_after_a_change`, `undo_never_loses_or_replaces_whatever_stops_it`, `a_stopped_move_can_be_undone`, `steps_that_follow_each_other_can_all_be_undone`, `whether_there_is_room_is_known_before_and_holds` |
| An answer that is lost | `work.rs`: `give` | `an_answer_that_is_lost_after_the_deed_costs_nothing_and_is_told`, `a_copy_with_half_a_file_gets_no_name` |
| A source that changes | `work/tree.rs`: `Marks` | `a_source_that_changed_during_the_copy_stays_whole`, `a_file_changed_while_the_source_is_removed_survives`, `a_source_that_changed_before_it_goes_to_the_trash_stays` |
| Very many files | `work/tree.rs`: `Marks`, `Names`, `Walk` | `a_move_of_very_many_files_needs_little_memory`, `too_many_files_are_told_before_there_is_no_memory` |
| What is told | `work.rs`: `Outcome` | `what_is_in_two_places_is_told_with_both`, `a_long_report_has_an_end` |
| Everything at once | `work/tests/walk.rs` | `nothing_is_lost_or_replaced_whatever_happens`, and `what_was_done_can_be_taken_back_whatever_happens` with more undos and more replaced things that come back: folders and requests by chance, one after the other, while another program changes files, a second window of Files works with the same Trash, services end, answers are lost, the disk is full, and at last the power goes. It judges by the texts on the disk, and by a list of its own of what a person allowed |
| The example above | | `the_example_in_the_documentation_is_so` |
| A copy that shares its bytes | `clone.rs`: `share` | `cp_only_falls_back_on_explicitly_unsupported_copies` |
| `mv` to another volume | `tools/src/moving.rs`: `across`, `Target` | In `tools/src/moving/tests.rs`: `a_stop_at_any_step_costs_no_file`, `a_service_that_falls_back_at_any_step_costs_no_file`, `a_failure_at_any_step_costs_no_file`, `an_answer_that_is_lost_at_any_step_costs_no_file`, `what_changes_in_the_source_at_any_step_survives`, `what_cannot_be_replaced_is_refused_before_anything_is_copied`, `a_failure_with_a_file_names_the_side_that_it_is_on`, `a_failure_in_a_folder_names_the_side_that_it_is_on`, `a_copy_can_be_the_only_one_because_of_others`, `a_copy_that_nobody_can_look_at_in_the_end_is_told`, `whatever_goes_wrong_one_hears_where_the_copy_is` |

The tests of `mv` use the disk in memory of this crate, which its feature `memory` makes public.

`cp` in the terminal uses `share` too, and else has its own code and the rules of Unix. It writes
over a file in its place and does not wait for the disk. A new file that it cannot finish is taken
away again. But if `cp` is stopped, or fails while it writes over a file, half a file is there under
the real name.

The tests run on a Mac, on a disk in memory and in a real folder. The code that asks a service of
Sumi (`disk/service.rs`) has one check in a guest: the test boot `fude-ps` runs the script
`user/testprogs/files/mv.sh`, which moves files and folders between the home and `/tmp`. There no
service ends, and nobody else writes. These cases are tested on the Mac only.

**To try it yourself**, from the root of the repository. The number is how many times the last kind
of test begins with new folders:

```sh
SUMI_FILES_WALKS=6000 cargo test --manifest-path user-std/Cargo.toml -p sumi-files
```

With more, it fails at number 6542: the case above, of a file that goes back from the Trash.

That such a run finds nothing proves nothing about the order of the steps. The tests that stop,
restart or change something before each single step do that.

**Further reading.** [The design of Files](../../superpowers/specs/2026-12-23-files-app-design.md)
has the decisions behind the questions and the Trash.
