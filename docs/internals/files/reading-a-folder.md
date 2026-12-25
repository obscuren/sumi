---
title: Reading a folder that changes meanwhile
description: How sumi-files gets names, sizes and times from a file service, and how rows keep their place and their meaning while the disk changes.
audience: internals
subsystem: files
topic: reading-a-folder
status: current
verified_at: "0000000000000000000000000000000000000000"
order: 10
sources:
  - user-std/sumi-files/
  - user/sumi-rt/src/ns.rs
  - user/sumi-rt/src/file.rs
  - crates/sumi-proto/src/dir.rs
  - crates/sumi-proto/src/file.rs
  - crates/sumi-proto/src/path.rs
  - docs/superpowers/specs/2026-12-23-files-app-design.md
---

# Reading a folder that changes meanwhile

A person opens a folder with 10,000 pictures and sorts it by size. The names are there at once. The
sizes come one by one, and while they come, a camera adds a picture, a program deletes another, and
the person clicks a row to select it, to delete it next.

If the rows are sorted anew with each size that comes, the row under the pointer is another one with
each picture on the screen. If the list only remembers "row 17" or the name, what is deleted in the
end may be a file that nobody chose. This chapter shows how `sumi-files` reads such a folder, and how
its list stays true and still at the same time.

**Prerequisites.** You should know what a folder and a path are, and that a program on Sumi reaches
files by asking a file service, such as `kurafsd` for `/home`, over a connection. No knowledge of
Kami is needed.

**After reading this chapter you should be able to:**

- say what a file service tells about a folder in one answer, and what it does not;
- follow a folder from the first question to the last size, and say what is asked in which order;
- say when rows move, and when they do not;
- say when two answers under one name are about two files, and what follows from it;
- find the code and the tests that hold this.

## The problem: a list is always late

A folder on a disk belongs to nobody in particular. Any program with the right to do so can change
it at any time. A program that shows it has a copy in memory, and that copy is late from the moment
it is made. No lock helps: a file explorer that kept all other programs out while its window is open
would be useless.

So the question is not how to be up to date. It is how to be late without harm:

1. **Each answer must fit what is there now**, or be dropped. An answer about a file that has gone
   must not change another row.
2. **What a person chose must stay what they chose.** If that is not possible, nothing is chosen.
3. **The rows must hold still** as long as somebody may be about to click one.

There is a second problem, of time. On Sumi a file service gives the names in a folder in pages, many
names in one answer, each with its kind: a folder or a file. Size, time and rights are not among
them. They need a question for each file. For 10,000 files that is 10,000 questions.

## The model: a reader that tells, and a list that follows

The work is divided in two.

- **The reader** asks the disk. It knows no rows. It tells what it finds as *changes*: "these are the
  names", "this one has 312 bytes", "this one is not there".
- **The list** takes changes and has the rows. It never asks a disk.

Between them goes only plain data. So the reader can work on another thread and wait as long as the
disk needs, while the list lives where the window is drawn. Later another part, which hears from the
file service what changes, can tell the same kinds of changes, and the list need not know the
difference.

For the rows the model has one more idea. The place of a row and its meaning are kept apart:

- its **place** comes from the order, and changes when the order does;
- its **meaning** is a *key*: a number that stands for one entry as long as it is there.

Who wants to remember a row remembers its key.

## Sumi's design

### Names and places

A name on a disk can be anything of 1 to 255 bytes but `.` and `..`, without `/` and NUL
(`sumi_proto::path::check_name`). A line break is allowed, and so is U+202E, which turns the text after it
around. A program called `invoice` + U+202E + `fdp.exe` would look like `invoiceexe.pdf`.

So `name.rs` has two functions that must not be mixed up:

| Function | Gives | For |
| --- | --- | --- |
| `shown` | the name with `�` for each control character and each mark for the direction | the eyes only |
| `check` | whether a person may give this name to something | a text that was typed |

The list keeps the name as it is on the disk, and every question uses that one. Two different names
can look the same when they are shown. They are two rows with two keys all the same.

`check` also refuses `.versions`, because Kura shows the earlier versions of a folder there. As a part
of a path it is an ordinary name, since one can walk to it.

A `Place` (`place.rs`) is a path from the root without `.`, `..` and empty parts. It is made only by
`parse`, `join` and `parent`, which keep it so. `..` at the root stays there. `holds` compares name by
name, so that `/a/b` does not hold `/a/bc`.

### The reader

`read` (`list/read.rs`) does this:

```mermaid
sequenceDiagram
    participant A as The app
    participant R as read
    participant S as File service
    R->>S: open the folder, read its names
    S-->>R: names and kinds
    R->>A: Names (all of them)
    loop until every entry has its answer
        R->>A: first: which rows are on screen?
        A-->>R: their names
        loop up to 64 entries, those on screen before the others
            R->>S: open one entry, ask for its size and time
            S-->>R: Meta, or why not
        end
        R->>A: Meta (up to 64 answers)
    end
```

**Figure 1. One reading.** The names come in one piece and first. Sizes and times follow in pieces
of at most 64. Before each piece the reader looks again at which rows are on screen, as the person
may have scrolled.

Some details matter:

- **The folder stays open.** All entries are looked up through the one connection that gave the names
  (`list/read/service.rs`). If the folder gets another name meanwhile, the answers are still about
  the same folder.
- **`stop` is asked before each question and before each telling.** When a person leaves the folder,
  nothing more is told, not even a piece that is half full. An answer that is due at that moment is
  still waited for.
- **There is an end to waiting.** The service of the folder has ten seconds for an answer. If one does
  not come in time, no further question is asked in this reading. The names that are left get the
  answer "not answered", so nobody waits for them for good.
- **An error means that nothing was told.** So "this folder cannot be read" and "this folder is
  empty" can never be mistaken for each other.
- **Mounts.** In `/`, the namespace service gives a mount only as "something is mounted here". Each
  mount is another service, and one that hangs must not keep a person out of the others
  (`list/read/turns.rs`). So the reader asks each what it is before it tells the names, and each has a
  quarter of a second for it. All together have one second. One that has not said it by then is shown
  as something unknown. Later, when size and time are asked for, each mount has a second of its own.
  One that is well now gets its right kind, with an `Added` before its `Meta`. One that still hangs is
  told as "not answered", and the reader goes on to the next.
  A service that is well but takes longer than that is told the same way, and its row says "other"
  until the folder is read again. An app must let a person try to open such a row.

What can go wrong with one entry has three names (`Trouble`):

| | When | What the list does |
| --- | --- | --- |
| `NotAllowed` | The service refuses | The row stays, without size and time |
| `Gone` | Nothing has this name any more | The row goes |
| `NotAnswered` | No answer in time, or one that says nothing useful | The row stays, without size and time |

Both file services refuse to open a file that the user may not read, and size and time are asked for
on an open file. So such a file has a name and a row, but no size, no time and no identity.

### The list

`Listing` (`list.rs`) has all entries in the order of their keys, and beside them the rows: where each
row finds its entry. `at` gives the entry of a row, and `find` the entry of a key.

**When a key ends.** A key comes from one counter for the whole process (`new_key`) and is never
given twice. A key that somebody kept from the folder before finds nothing in this one.

| What is told | The key |
| --- | --- |
| The entry has another name now | stays |
| The folder was read again, and the name is still there | stays |
| Size or time changed | stays |
| The entry went, and the same name came back | is new |
| Under the same name there is another file | is new |
| Under the same name there is a folder now, not a file | is new |

The fifth line needs a way to tell two files apart. A `Stat` answer names the file by two numbers, one
for the service and one for the file ([invariant P8](../../invariants.md)). The list keeps this
`Identity` of each entry, also when a later question gets no answer. When an answer has another one,
the row stays where it is but gets a new key.

This is all that an app needs to know about it. It looks its keys up after each change, and one that
finds nothing is no longer chosen. It cannot happen that a file is chosen because it has the name of
one that was.

A service that gives no numbers has zeros in both. There the list cannot see such a change, and the
key stays.

**When rows move.** Rows are always in the order of names, sizes, kinds or times, with folders
first. An order by name or kind is known as soon as the names are. For size and time each entry has
the values that it is *sorted by*, apart from those that are *shown*. There is one rule:

> The values to sort by are taken over at the moment when no entry waits for an answer any more
> (`settle`). An entry without such a value stands after the others.

All of this follows from it:

- In a folder that is read for the first time nobody has a value. So all stand by name until the last
  size is in, and then the rows are sorted once.
- When the folder is read again, the old values hold until the last answer. The rows stay.
- A file that comes later stands last until its size is there. It does not throw the others back to
  the order of names.

`waiting` says how many answers are still to come. An app can show it as progress.

## A worked example

A folder has four entries. The person sorts by size, the smallest first, and only the row of
`b.txt` is on screen. The keys begin at 41.

| Step | Told | Rows | `waiting` |
| --- | --- | --- | --- |
| 1 | `Names`: photos (folder), `a.txt`, `b.txt`, `c.txt` | photos, a, b, c | 4 |
| 2 | `Meta`: `b.txt` 900 bytes, file 7 | photos, a, b, c | 3 |
| 3 | `Meta`: `a.txt` 300, photos 0; `c.txt` is gone | photos, a, b | 0 |
| 4 | `Added`: `d.txt` | photos, a, b, d | 1 |
| 5 | `Meta`: `d.txt` 100 | photos, d, a, b | 0 |
| 6 | `Names`: photos, `a.txt`, `b.txt`, `d.txt` | photos, d, a, b | 4 |
| 7 | `Meta`: `b.txt` 50 bytes, **file 12** | photos, d, a, b | 3 |
| 8 | `Meta`: the others as before | photos, b, d, a | 0 |

**Table 1. Eight changes.** They are cut smaller than the reader would, which puts four entries into
one piece.

In step 1 `b.txt` gets key 42, and the person selects it.

In step 2 its size is shown, but the row does not move: three entries still wait. In step 3
`c.txt` was deleted between its name and its size. It is told as `Gone`, its row goes, and nobody waits
for it. Now no entry waits, and the rows are sorted by size. It happens that `a.txt` was before
`b.txt` already.

In step 4 a file is added. It has no size yet and stands last. In step 5 it takes its place.

Before step 6 some changes were missed, so the folder is read again. All four names are still there
and keep their keys and sizes. The rows hold still. But meanwhile another program wrote a new
`b.txt` in the place of the old one. The list can see that only in step 7: the file with number 7 is
file 12 now. The row stays in its place, but key 42 is gone. The app looks it up, finds nothing, and
no row is selected any more. If the person now presses Delete, nothing is deleted.

In step 8 the last answer is in, and the rows are sorted by the new sizes.

## What it does not promise

- **The list is late.** Between an answer and the next action anything can happen. Whoever changes a
  file has to look at it once more, by its identity. That is a matter of the part that will change
  files.
- **Changes hold in the order in which they are told.** To tell one twice does no harm, and one
  about a name that is not there does nothing. But "added, then gone" and "gone, then added" are two
  different stories, and the list cannot know which is right. So one reader tells about a folder at
  a time.
- **A rename is not enough alone.** The list may not know the old name, and then `Renamed` does nothing.
  So whoever tells one always tells `Added` for the new name after it, and then its `Meta`. An example:
  the folder is watched from now on, then `b` becomes `c`, `c` is deleted and `a` becomes `b`, and only
  then the names are read, which gives `b`; when the three changes are told after that, they take `b`
  away, and only the `Added` brings it back.
- **Two files under one name between two answers.** If the first is gone before anybody asked for its
  identity, the list never knew it, and the key stays with the second. Such an entry has no
  identity yet, so nothing can be done to it by its identity either.
- **Kinds are what the name and the service say.** A folder whose name ends in `.app` counts as an app.
  Nobody looks inside.

## Cost

Let *n* be the number of entries. The reader asks *n* questions, one after the other, and each opens
and closes a connection. That is by far the largest part, and it depends on the file service. It has
not been measured in a guest yet.

The rest is work in memory. Sorting costs *n* log *n* comparisons, once for the names, once when the
last size is in, and once for each change that adds or takes away an entry. A piece of 64 sizes looks
up 64 names among *n* and moves nothing.

| 10,000 files, release build on a Mac with other work on it | |
| --- | --- |
| From all names to the first rows | 3 ms |
| All sizes, in 157 pieces | 6 ms, the slowest piece 2 ms |
| Memory of the list | 1.7 MiB |
| Most memory while a real folder is read into a list | 4.2 MiB |

**Table 2. One run, on 25 December 2026.** The names had 26 bytes. The numbers are for the size of
the cost and not a limit that something checks.

If all 10,000 files are others than before under the same names, reading again costs more: each piece
has new keys and is sorted for itself, 0.4 s in all in the same run.

## Other ways that were not taken

- **`std::fs`.** It would do for names and sizes. But on Sumi it does not give the numbers that tell
  two files apart, and it waits for an answer without an end. So on Sumi the reader speaks the
  protocol itself (`list/read/service.rs`). On the Mac, where the tests run, it uses `std::fs`
  (`list/read/host.rs`).
- **A listing with sizes in it.** One question for a whole page of files with size and time would save
  almost all of the 10,000. It needs a change of the protocol. The
  [design](../../superpowers/specs/2026-12-23-files-app-design.md) asks for it only if 2,000 files
  take more than a second in a guest.
- **Numbers in names as numbers**, so that `a2` comes before `a10`. Names go by their letters without
  case, and then by their bytes. That is simple to foresee, and the same in every folder.
- **To sort by the sizes known so far.** It shows something useful earlier, but the rows run under the
  pointer.

## Where to find it

| What | Code | Tests |
| --- | --- | --- |
| Names for the eyes, names to give | `name.rs`: `shown`, `check`, `beside` | `odd_names_are_shown_with_marks_and_used_as_they_are`, `a_file_service_takes_the_same_names` |
| Places, and completing what is typed | `place.rs`: `Place`, `complete` | `a_place_never_leaves_the_root`, `completion_ends_between_two_letters` |
| The reader | `list/read.rs`: `read` | `a_stopped_read_tells_nothing_more` (stops after every single step), `the_rows_on_screen_come_before_the_others`, `an_entry_can_go_between_its_name_and_its_size`, `a_service_that_is_silent_is_not_asked_again` |
| Who has how long for an answer | `list/read/turns.rs`: `Turns` | `a_mount_that_hangs_takes_no_time_from_the_others`, `all_mounts_together_have_a_limit_and_a_second_turn` |
| Keys | `list.rs`: `Listing::apply`, `new_key` | `a_key_is_never_used_again`, `a_rename_keeps_the_key`, `a_rename_of_an_unknown_entry_is_made_whole_by_added`, `a_second_list_keeps_the_keys_of_what_is_still_there`, `another_file_under_the_same_name_gets_a_new_key` |
| Order | `list.rs`: `settle`, `Rank` | `sorting_by_size_waits_for_all_sizes`, `rows_stay_where_they_are_while_a_folder_is_read_again`, `folders_come_first_in_every_order_and_both_ways` |
| All of the list together | | `the_example_in_the_documentation_is_so`, `any_changes_in_any_order_leave_a_whole_list`: 20,000 changes by chance, each compared with the names that must be there |

The tests run on a Mac, against folders that a test makes up and against a real one. The code that
asks a service of Sumi is only compiled so far, for both architectures. It has not run in a guest.

**To try it yourself**, from the root of the repository:

```sh
cargo test --manifest-path user-std/Cargo.toml -p sumi-files
```

**Further reading.** [Rows and clicks in Kami](../kami/rows-and-clicks.md) shows the other half: how a
table on the screen uses the keys, and which row a click is for.
