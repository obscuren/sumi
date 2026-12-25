---
title: Reading a folder that changes meanwhile
description: How sumi-files gets names, sizes and times from a file service, how it hears of changes, and how rows keep their place and their meaning meanwhile.
audience: internals
subsystem: files
topic: reading-a-folder
status: current
verified_at: "176f97e5d36fa6fa13f7e9de0549053630f63bf9"
order: 10
sources:
  - user-std/sumi-files/
  - user/sumi-rt/src/ns.rs
  - user/sumi-rt/src/file.rs
  - user/sumi-rt/src/watch.rs
  - crates/sumi-proto/src/dir.rs
  - crates/sumi-proto/src/dir/watch.rs
  - crates/sumi-kurafs-serve/src/tree/watches.rs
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
- say why a watch is only a reason to look, and when the folder is read again;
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
disk needs, while the list lives where the window is drawn.

A third part, the **follower**, stays with the folder while it is open. It starts the reader, then
hears from the file service that something happened, looks, and tells the same kinds of changes. The
list need not know the difference.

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

What can go wrong with one entry while a folder is read has three names (`Trouble`). The others are
for [changes](changing-files.md):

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
| An answer said which file it is, and the one before could not | is new |

The fifth line needs a way to tell two files apart. A `Stat` answer names the file by two numbers, one
for the service and one for the file ([invariant P8](../../invariants.md)). The list keeps this
`Identity` of each entry. When an answer has another one, the row stays where it is but gets a new key.

The last line is about files that nobody could open for a time. Without numbers, one such file looks like
any other that takes its name. So if a file with an identity is there next, it gets a new key, even if
it was the same one all the time. A selection is lost then that could have stayed. Without this rule a
person could choose one file and delete another. In short: **a key that has an identity stood for no
other file since its first answer.** Before the first answer there is only a name, see
[below](#what-it-does-not-promise).

This is all that an app needs to know about it. It looks its keys up after each change, and one that
finds nothing is no longer chosen. Once an entry has an identity, it cannot happen that a file is
chosen because it has the name of one that was.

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

### The follower

`follow` (`watch.rs`) is one job for one folder, from the moment it is opened until the person leaves
it. All that it tells is `News`: which folder it is, a change for the list, or one last word.

**What a watch gives.** `kurafsd` can keep a *watch* on a folder. It then has an answer for the
question "what is next?": a name was made, removed, changed, or is now another name. Four things about
it decide how the follower is built:

- An event has the name and the number of the file, and no size, no time and no kind.
- The service holds at most 32 events that nobody took. With one more it drops all of them and says
  only `OVERFLOW`, until somebody scans the watch.
- It watches a folder of at most 512 entries, and gives a user 8 watches in all.
- Nothing tells a watch that its folder got another name. If the folder is removed, the watch ends
  as if it were refused.

**First the watch, then the names.** What happens between the two is then both in the names and in the
events. The other way round, it would be in neither.

```mermaid
flowchart TD
    A[Which folder is at the place?] --> B[Open a watch]
    B -- made, or never possible here --> C
    B -- refused --> R{Was the folder read since the last watch?}
    R -- no --> C
    R -- yes --> T
    C[Read the names. Is it still the same folder?] --> D[Read sizes and times]
    D --> E{Is there a watch?}
    E -- never possible here --> Q[Quiet]
    E -- refused --> T{Is there a try left?}
    T -- yes, after 50, 250, 1,000 ms --> A
    T -- no --> L[Read the folder a last time] --> Q
    E -- yes --> F[Wait for events]
    F -- some --> G[Look at each name, tell what is there] --> F
    F -- overflow --> H[Wait out the second, scan] --> C
    F -- the watch ended --> T
    F -- 5 s passed --> I[Which folder is at the place?]
    I -- the same --> F
    I -- another --> T
    I -- none --> J[Gone]
```

**Figure 2. The way of one job.** Each box that asks the service also hears a stop. Not in the figure: if
there is no folder at the place at any of the questions, the job ends with `Gone`; if the service gives no
answer, that counts as a failed try, and after the last one the job ends with `Trouble`.

While the watch is refused, the folder is not read with each try. But what happens meanwhile is told by
nobody. So before `Quiet` the folder is read once more, unless it was read just then. If that fails, the
job ends with `Trouble`. If another folder came to the place meanwhile, the job goes round again after one
second, for as long as that happens. So however a service answers, no way leads round without a pause.
Only a scan can begin again at once, as [Cost](#cost) says.

**An event is only a reason to look.** Suppose that `a` becomes `b`, and another file is made with the
name `a`, all between the watch and the names. The list gets the new `a` and `b`. Then comes the old event
"`a` is now `b`". A list that did as it says would take the new `a` for `b`, and lose a row.

So the follower remembers the number of each file that it told, and does this with the events that
came together (`catch_up`):

1. It tells a rename only if the file that the list has under the old name is the one of the event. If
   that file has no number, as nobody could open it, it is that one only if no event brought
   something else to the name.
2. It looks at each name that was in an event, once, however many events there were.
3. It tells what it saw: the entry is there, with this size, or it is gone. If the new name of a rename
   is there, it says so with `Added` even if the list should know it. So the list is right whatever it
   had before.

All changes of one look are told right after each other. A program that saves a file writes
`doc.part` first and then gives it the name `doc`. Of that the person sees only that `doc` changed.

**A name that goes during the reading** is a special case. The reader finds nothing under `a` and
says so. But perhaps `a` is `b` by now, and the event that says it is still at the service. If the row
went at once, a selection in it would be lost. So the follower holds that answer back and gives it with
the first events after the reading, when it knows more.

**How often.** A file that is being written makes an event for each write. The follower takes all events
but looks at them at most five times a second, and first waits 20 ms for what belongs together. A
folder is read again at most once a second, counted from the end of the last reading. A reading that is
due always comes, also if nothing more happens. So the last change of a long stream is never missing.

**When it reads again.** Whenever something can have happened that nobody told: after an overflow, after
a watch that ended, and for another folder at the same place.

**Which folder it is.** Someone can move the open folder away and make a new one with the same name.
The watch and the open connection stay with the old one. So the follower looks at the place before it
opens the watch, again when the names are there and before they are told, and then every five seconds. If
it finds another folder, it begins from the start and tells `Folder` again. An app then begins with an
empty list: a row of the old folder says nothing about the new one.

**How it ends.** Each job tells at most one of these, and then nothing more:

| Last news | What it means | The list |
| --- | --- | --- |
| `Quiet(NotOffered)` | This service has no watches, as `ramfsd`, or not for this folder | true when it was read |
| `Quiet(TooMany)` | More than 512 entries, or more than 8 watches. The service does not say which | true when it was read |
| `Quiet(Refused)` | The watch failed, and three more tries too | read once more, and true then |
| `Trouble(why)` | The folder cannot be read | old, or there is none |
| `Gone` | There is no folder at the place | old, or there is none |
| none | The person left | |

After `Quiet` the app has to read the folder again when there is a reason to, by starting a new job.
A failure counts only with those right before it. Once an event came, or five quiet seconds passed,
the tries begin anew.

**How a stop is heard.** The job waits for the service and for the stop at the same time
(`Watch::wait_or`). The service takes only one question at a time from a watch, and the question
cannot be taken back. So if the wait ends because of the time, the question stays with the service, and
the next wait takes its answer. After a stop nobody takes it: the watch is closed, and the service
forgets the question with it.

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

Before step 6 there was an overflow, so the folder is read again. All four names are still there
and keep their keys and sizes. The rows hold still. But meanwhile another program wrote a new
`b.txt` in the place of the old one. The list can see that only in step 7: the file with number 7 is
file 12 now. The row stays in its place, but key 42 is gone. The app looks it up, finds nothing, and
no row is selected any more. If the person now presses Delete, nothing is deleted.

In step 8 the last answer is in, and the rows are sorted by the new sizes.

## What it does not promise

- **The list is late.** Between an answer and the next action anything can happen. Whoever changes a
  file has to look at it once more, by its identity. [Changing files](changing-files.md) shows how.
- **Changes hold in the order in which they are told.** To tell one twice does no harm, and one
  about a name that is not there does nothing. But "added, then gone" and "gone, then added" are two
  different stories, and the list cannot know which is right. So one job tells about a folder at
  a time.
- **A rename is not enough alone.** The list may not know the old name, and then `Renamed` does nothing.
  So whoever tells one has to say after it what is under the new name now: `Added` and then its `Meta`,
  or `Gone`. An example: the folder is watched from now on, then `b` becomes `c`, `c` is deleted and `a`
  becomes `b`, and only then the names are read, which gives `b`. When the three changes are told after
  that, they take `b` away, and only the `Added` brings it back. The follower looks once, after all
  renames that came together.
  If `a` became `b` and then `c`, it tells both renames, and then `Added` and `Meta` only for `c`.
- **A moved folder is seen after some seconds.** Up to five of them pass before the follower looks at
  the place. Meanwhile the list shows the folder that was there.
- **The time of a folder in the list can be old.** When something is made or removed inside `photos`, the
  service gives `photos` a new time, but tells it only to those who watch `photos` itself. A list of the
  folder above shows the old time, and sorts by it, until it is read again.
- **A selection can be lost where it need not be**: if an entry gets another name and the event is lost
  in an overflow, or if nobody could open the entry for a time or the service did not answer.
- **A key can stay on a file that nobody can open**, although it was another one's. Three ways lead there:
  - After an overflow, a file that cannot be opened has the name of one that could. There are no numbers to
    compare, so the key stays.
  - The same with two files of which neither could ever be opened.
  - Two events about such a file, of which the service gives the second more than 20 ms after the first.

  An app sees a row without `Meta`: no size, no time and no identity. What changes files asks for an
  identity, so nothing can be done to such a row. As soon as the file has an identity, it has a new key.
- **Two files under one name between two answers.** If the first is gone before anybody asked for its
  identity, the list never knew it, and the key stays with the second. This is so only until the first
  answer. Until then the entry has no identity, so nothing can be done to it. But a row that a person
  chose in that short time can be another file after it. It is chosen only by its name. So an app must
  not delete by such a row. It waits for `Meta` and shows what is chosen, or lets the person choose again.
- **Kinds are what the name and the service say.** A folder whose name ends in `.app` counts as an app.
  Nobody looks inside.

## Cost

Let *n* be the number of entries. The reader asks *n* questions, one after the other, and each opens
and closes a connection. That is by far the largest part, and it depends on the file service. It has
not been measured in a guest yet.

While nothing happens, an open folder costs one question every five seconds, to see whether it is still
there. While much happens, it is at most five looks at the names that changed, or one reading, each
second. Only when 256 events have come does it look sooner. After an overflow the scan asks once for each entry, at most 512 of them. But if something changes in
the folder during the scan, it begins again at once and without a pause, for up to one second. In a folder
that changes all the time it asks without end for that second, and fails. Then the folder is read, and a
new watch is opened, which takes only one question.

The rest is work in memory. For a watched folder the follower keeps each name once more, at most 512 of
them. For one that is not watched it keeps none. Sorting costs *n* log *n* comparisons, once for the names, once when the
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
- **Watching as one job and reading as another.** Then a size could come after the rename of its file,
  under a name that the list no longer has, and the list would wait for it for good.
- **To take the numbers that a scan gives** and compare them with the list. A scan has no kinds and no
  sizes, so the folder has to be read all the same.
- **A second watch on the folder above**, to hear at once that the open one was moved. It would cost one
  of 8 watches for each window, and the folder above can be moved too.
- **To sort by the sizes known so far.** It shows something useful earlier, but the rows run under the
  pointer.

## Where to find it

| What | Code | Tests |
| --- | --- | --- |
| Names for the eyes, names to give | `name.rs`: `shown`, `check`, `beside` | `odd_names_are_shown_with_marks_and_used_as_they_are`, `a_file_service_takes_the_same_names` |
| Places, and completing what is typed | `place.rs`: `Place`, `complete` | `a_place_never_leaves_the_root`, `completion_ends_between_two_letters` |
| The reader | `list/read.rs`: `read` | `a_stopped_read_tells_nothing_more` (stops after every single step), `the_rows_on_screen_come_before_the_others`, `an_entry_can_go_between_its_name_and_its_size`, `a_service_that_is_silent_is_not_asked_again` |
| Who has how long for an answer | `list/read/turns.rs`: `Turns` | `a_mount_that_hangs_takes_no_time_from_the_others`, `all_mounts_together_have_a_limit_and_a_second_turn` |
| The follower | `watch.rs`: `follow`, `Source` | `a_change_between_watch_and_list_is_not_lost`, `a_stop_at_any_moment_is_the_end`, `an_old_rename_does_not_move_another_file`, `the_last_change_of_a_stream_is_seen`, `another_folder_at_the_place_is_told_as_another_one`, `quiet_comes_only_after_what_happened_before_it`, `whatever_the_service_answers_it_is_not_asked_without_a_pause` |
| The follower with a service of Sumi | `watch/live.rs`: `Live`; `Watch::wait_or` in `sumi-rt` | none on the Mac |
| Keys | `list.rs`: `Listing::apply`, `new_key` | `a_key_is_never_used_again`, `a_rename_keeps_the_key`, `a_rename_of_an_unknown_entry_is_made_whole_by_added`, `a_second_list_keeps_the_keys_of_what_is_still_there`, `another_file_under_the_same_name_gets_a_new_key`, `an_identity_after_an_answer_without_one_is_another_row`, `a_file_that_nobody_could_open_does_not_give_its_key_to_a_saved_one` |
| Order | `list.rs`: `settle`, `Rank` | `sorting_by_size_waits_for_all_sizes`, `rows_stay_where_they_are_while_a_folder_is_read_again`, `folders_come_first_in_every_order_and_both_ways` |
| List and follower together | | `whatever_happens_the_list_is_true_in_the_end`: 6,000 folders in which anything happens at any moment, with overflows, scans that fail and watches that end. It also checks that no key with an identity stood for another file |
| All of the list together | | `the_example_in_the_documentation_is_so`, `any_changes_in_any_order_leave_a_whole_list`: 20,000 changes by chance, each compared with the names that must be there |

The tests run on a Mac, against folders that a test makes up and against a real one. The code that
asks a service of Sumi is only compiled so far, for both architectures. It has not run in a guest.

**To try it yourself**, from the root of the repository:

```sh
cargo test --manifest-path user-std/Cargo.toml -p sumi-files
```

**Further reading.** [Rows and clicks in Kami](../kami/rows-and-clicks.md) shows the other half: how a
table on the screen uses the keys, and which row a click is for.
