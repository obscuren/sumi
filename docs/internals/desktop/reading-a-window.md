---
title: How one program reads the window of another
description: How appd lets Kokoro ask which windows are open, what is in one of them and which rows of a table match, and where a question stops for a program that may not ask, a lock and an app that sends nonsense.
audience: internals
subsystem: desktop
topic: reading-a-window
status: current
verified_at: "3066bec45927e33dc5da187db9a98cf1bce7c7c1"
order: 10
sources:
  - user-std/appd/src/reads.rs
  - user-std/appd/src/reads/tests.rs
  - user-std/appd/src/system.rs
  - user-std/appd/src/guest.rs
  - user-std/appd/src/admission.rs
  - user-std/appd/src/driver/desktop.rs
  - user-std/appd/src/driver/desktop/clients.rs
  - user-std/appd/src/driver/ending.rs
  - user-std/sumi-exchange/src/wire.rs
  - user-std/sumi-exchange/src/semantics.rs
  - user-std/sumi-exchange/src/semantics/parts.rs
  - user-std/sumi-exchange/src/find.rs
  - user-std/sumi-exchange/src/find/parts.rs
  - user-std/sumi-exchange/src/find/tests/walks.rs
  - user-std/kami/src/runtime/describing.rs
  - user-std/kami/src/runtime/reading.rs
  - user-std/windowd/src/observe.rs
  - user-std/kokoro/src/state.rs
  - user-std/kokoro/src/steps.rs
  - crates/sumi-proto/src/window/listing.rs
---

# How one program reads the window of another

A person has selected two orders in a print shop's app, opens Kokoro, the assistant, and asks "When can
these be ready?" To help, Kokoro needs to know what "these" are. So a program has to learn what is in
the window of another one.

That is the most private thing on a desktop. If any program could do it, a game could read
letters. If the assistant could do it at any time, it could read while nobody looks. And the app
that is read may be broken, or may try to break the reader. This chapter follows one question from
Kokoro to the app and back, and shows what each step refuses.

**Prerequisites.** You should know that programs on Sumi send each other messages over channels, and
that the kernel puts a stamp on each message that says which process sent it. [How a window describes
itself](../kami/describing-windows.md) shows what a description is and how an app makes it.

**After reading this chapter you should be able to:**

- say who takes part in a read, and what each of them knows;
- follow a description of several parts, and say who holds it when;
- say at which points a lock or another window in front ends a read;
- say why `appd` writes a description anew and does not pass it on;
- say what a search in a table has in common with a read, and what is its own;
- find the code and the tests that hold this.

**What runs today.** Kokoro is in the image of the desktop since 25 December 2026. All of this has run in
tests on the host. In a guest (`kokoro-check`, on x86 and aarch64) Kokoro has asked for the list and read
the terminal's window, again after it came back to the front. In step 7 of `kokoro-check` (x86 and aarch64, 26 December 2026) it also
asked Print Shop, a Kami app, for what is selected. The check does not look at that answer.
`appd` can also pass on [a search in a table](#a-search-in-a-table). Every Kami app answers
one for its tables. In step 8 Kokoro asked Print Shop to find the largest order among 5,000 on both architectures. That a model has Kokoro
[look into a window](#which-windows-kokoro-reads-and-when) ran in `kokoro-check` too, on 26 December 2026: into a terminal that
another window covers.

## The problem: three parties without trust

Three programs take part, besides the kernel:

| Program | Knows | Must not be trusted with |
| --- | --- | --- |
| The reader, such as Kokoro | What it wants to know | When it may ask, and how often |
| The app | What is in its window | That its answer has the right form, or comes at all |
| `windowd` | Which windows there are and which is in front | It is part of the system, but it does not know which program has which rights |

If the reader talked to the app, every app would have to decide who may read it, and most would be wrong.
So there is a broker between them.

## The model: a broker that decides anew at each step

A broker can go wrong in a way that is easy to miss: it checks a right once, at the start, and then
goes on for seconds while the world changes. Meanwhile the screen can be locked, another window can come to
the front, or the app can end.

So here a read is not one long action. It is a row of short ones, each begun by a message. Between
two of them the broker does other work, and at each one it asks again what may have changed.

What cannot change is asked once, and first: whether this program may read windows at all. A program that
never may gets the same answer always. It must not learn from the answer whether, for example, the
screen is locked.

## Sumi's design

### Who may ask

The broker is `appd`, which starts the programs of a desktop. It has a table of the apps that
come with the system (`APPS` in `system.rs`), and one column of it is `reads_windows`. Only Kokoro has a yes
there.

The right belongs to a running copy. When `appd` starts an app from the boot image and its code is what the
table and the login say, the record of the running program (`ChildJob`) keeps the line of the table.
A copy of Kokoro in the home folder has the same name and the same id, but not that line. When a request
comes, `appd` knows from the channel which program sent it, compares the kernel's stamp, and takes the
line from that record:

```rust
let told = reads.message(peer, child.system(), protected, &m, &out);
```

The first thing that `message` does for a request is to look at that line.

Without the right the answer is `Denied`, and the program lives on.

### When a reader may ask first

A new window can have the keys (`Focus`) before its first picture. But it is in front only when it has a picture
too, and until then every question of its program gets `NotNow`.

So the program must not take the first news of the keys for "I am in front". `Dispatcher` in
`user-std/sumi-app`, which orders the events of every app, passes it over until the window is open. After the
picture `windowd` sends a snapshot (`Activity`) that says who has the keys then. So an app always gets `DidOpen`
first, and after that `DidBecomeActive`, whether the keys came before the picture or after it. Kokoro asks at `DidBecomeActive`.

The answer can be `NotNow` all the same, as when `windowd` took more than 500 ms, or when the screen is locked just
then. This goes for the list and for each window: before a window is read, `appd` asks `windowd` again who is in
front. So Kokoro can have the list and then hear `NotNow` about a window that is in full view. The answer does not
say which of the two it was, and Kokoro's words fit both.

If Kokoro has left the front by then, as when it closes because the person opened an app in it, that is why it was
refused. Then it says nothing and keeps what it showed (`refused_behind`). If it hears of the refusal first and closes after
that, the words are gone at the next opening (`forget_refusals`), also if the look of that opening finds nothing.
**The limit:** as an ordinary window Kokoro does not close when another one takes the front. If it hears of the refusal before
it hears that, the words stay until the next look, as a window that is really out of view looks the same to it.

Else Kokoro says so at once. If it is still in front a second later, it looks once more by itself. It does so once for the
list and once for a window, as the look that gets the list can fail at the window. After that it
waits for the person, or until it comes to the front again. It does not do this after a question, as the look
would take away what the window says of that question.

### Which windows Kokoro reads, and when

What Kokoro does with this right depends on the model that it is going to ask. For a model without tools the
person sees before **Enter** what goes along, so Kokoro reads the window behind it at once. A model with tools
(`tools = true` in `/etc/models.toml`) gets no window with the question, and none is read for it before Enter.

On its first look Kokoro does not know yet which kind it is. It asks for the list of windows and for the list
of models at the same time, and `Kokoro::go_on` begins no read until the models are there. If they cannot be
listed, or if there is none, it reads as for a model without tools. The first picture and the list of
apps wait for neither.

After that the model of the last look is known, and Kokoro does not wait for the list again if that one had
no tools. So there is one case left: an administrator turns tools on while Kokoro is open, and the next look can
still read the windows that would have gone along: the window in front, and those that the person added in full. It
begins no new one once the list of models is there. These descriptions are dropped. They are never shown and never sent,
as `Shown` for a model with tools holds names only, and nothing goes before the person has pressed Enter for the new label.

After Enter the model decides what is read, among the windows that the label counted. Suppose that it counted five, and the
person asks "Which of these is paid?" with two orders selected:

1. The model calls `windows`. Kokoro asks for the list, and then reads the window that was in front, 40. This is
   one step. The model gets five names, such as `@kqz1`, and that two rows are selected in the first window. `Search` keeps
   which name stands for which window.
2. The model calls `look` with `@kqz1`. Kokoro finds window 40 for it, reads it again, and sends the text that
   `sumi_ai::look` makes of the description. A name that is in no result of this question finds no window, so nothing
   is read.

3. For "Which is the largest?" it calls `find` with the name of the table that `look` gave. `sumi_ai::Tables` makes the
   question for the app from the last description of that window, and Kokoro has [the table searched](#a-search-in-a-table).
   If the app says `Changed`, the description is old. Kokoro reads the window again before it tells the model, or the
   same call would be refused each time.

So the reader is Kokoro, but the choice is made by a model that has read texts from other windows, and one of
them can tell it to look into another. That is why the person sets the limit before the question, and not the model:
a window that was taken out, or that opened later, has no name. `appd` does not know of this limit. It lets Kokoro read
any window while it is in front.

One read runs at a time, so a question never uses more than one of the eight open ones.

A step hears `NotNow` if the person has gone to another window. Then it waits for
the next `DidBecomeActive`. While Kokoro is in front, `NotNow` can mean a lock, a slow desktop or a window that is
minimised, and Kokoro asks three times at most, a second apart. After `Busy` it asks once more, a second later. Every other
word is final, and goes to the model in a sentence (`sumi_ai::why`). The tests are in
`user-std/kokoro/src/tests/tools.rs`, and `looks.rs` and `finds.rs` beside it.

### One read, step by step

Kokoro has got a list and asks for window 40, the print shop's. The description has two parts.

```mermaid
sequenceDiagram
    participant K as Kokoro
    participant A as appd
    participant W as windowd
    participant S as Print Shop
    K->>A: Read(7, 40, part 0)
    Note over A: may it? is there such a window? does it describe itself?
    A->>W: is Kokoro in front?
    W-->>A: yes
    A->>S: Describe(1, 40, part 0)
    S-->>A: Described(1, bytes)
    A->>S: Describe(1, 40, part 1)
    S-->>A: Described(1, bytes)
    Note over A: whole: checked and written anew
    A->>W: is Kokoro in front?
    W-->>A: yes
    A->>K: ReadPart(7, first part)
    K->>A: Read(7, 40, part 1)
    A->>W: is Kokoro in front?
    W-->>A: yes
    A->>K: ReadPart(7, last part)
    Note over A: nothing is kept
```

**Figure 1. A description of two parts.** Kokoro gets nothing before `appd` has all of it, and `windowd` is
asked before an app is asked and before each part goes out.

Between any two arrows `appd` can do something else, such as start another program. Nothing in it
waits for the print shop. `Reads` in `reads.rs` holds where the read is:

| State | Holds | Ends after |
| --- | --- | --- |
| `Asked` | The parts so far, unread but for their form, and which part is next | 1 second from the question to the app, for all parts |
| `Checked` | The new parts that the reader has not fetched | 2 seconds from when the description was whole |

There is one read or none. If the reader begins another one, the old one is dropped. A second program
with the right, if there is ever one, gets `Busy` meanwhile.

**Two numbers.** The reader numbers its requests: 7 here. The app gets another number, 1, which `appd`
counts itself. Suppose the app is slow, Kokoro gives up, and asks again. If both questions had the
number of the reader, and the reader used one twice, the late answer to the first would be taken for the
answer to the second. A number that `appd` never uses twice cannot be mixed up.

**Eight open questions.** An app that hangs takes nothing from its channel, and the channel holds 64
messages. If Kokoro looked again and again, its questions would fill it. The app might then wake, and the
person paste something: `appd` could not send its reply, and would end the app with all that is not
saved. So `appd` notes which questions of an app are open. At eight it gives `NoAnswer` for the app's windows
without asking it again.

Why eight and not one? An app that is well can lose an answer too: it drops it if its channel is full or
memory is short. With one it could then never be read again. An app takes its questions in order, so an
answer to one settles all before it. The next read that works makes everything good again.

### Why the description is written anew

`appd` puts the parts together with `Assembler` and gets a `Snapshot`, or an error. It could now send on
the bytes that it has just checked. It does not. It calls `Snapshot::parts` and sends what that writes.

The difference is small and matters. The format allows records of kinds that a reader does not
know: from 128 on they are skipped, so that a later version can add something. `appd` skips them without
looking. If it passed the bytes on, an app could send the reader things that nobody has checked. In what
is written anew there is only what `appd` has understood.

A description that is wrong in any way is dropped whole, and the reader gets `Bad`. It may have a part
that is cut off, one that is missing, or parts of two moments. It may also name another window, another
copy of the app, or another desktop. The app is not ended for it. It may be an app of a later version,
and it is the person's.

### A search in a table

The print shop has 5,000 orders, and a description has the rows that are in view. "Which order is
the largest?" cannot be answered from it. So a reader can also ask the app to search all rows of a table. The
question (`Query`) says which rows, sorted by what, and how many. The answer (`Found`) has these rows, how
many match and what they add up to. Or it is a refusal, such as "there is no such column", which is an answer too.

For `appd` a search **is a read with a question in it**. It goes through the same functions of `Reads`, so
nothing that holds for a read can be forgotten for a search: the right, who is in front, the lock, the two
numbers, the eight open questions, the 48 in ten seconds, and one at a time over both kinds. If Kokoro
begins a search while it reads, the read ends, and the other way round.

| | A read | A search |
| --- | --- | --- |
| The app says at its start that it answers | `Describes` | `Finds` |
| Reader to `appd` | `Read` | `Seek`, with the question |
| `appd` to the app | `Describe` | `Find`, with the question |
| The app to `appd` | `Described` | `Found` |
| `appd` to the reader | `ReadPart` | `SeekPart` |
| No answer, from either | `ReadFailed` | `ReadFailed` |
| The app's time | 1 second for all parts | 3 seconds up to the first part, then 1 second for all others |
| The reader's time to fetch | 2 seconds | 2 seconds |

**Why the time is in two pieces.** To search 5,000 rows takes an app longer than to describe a window, and it
goes on answering the person in between. But when the first part comes, all is found. What is left is
only sending, for which a second is enough, as for a description.

**What `appd` checks.** The parts are put together, read and written anew, as with a description. The answer
must make sense in itself (`Found::check`): no more rows than match, no sum that the smallest and the largest
value make impossible. And it must fit the question (`Found::answers`, `Refused::answers`): exactly the rows that
were asked for, neither more nor fewer, and all rows only for a reader that asked for all. The totals are there if
all rows were looked at, and no row has an amount beyond the largest or the smallest one. A refusal names a column of
the question, and only of groups there can be too many.
Otherwise the reader gets `Bad`. An app must also answer in the kind in which it was asked: a description is
no answer to a search.

`appd` cannot check whether the answer is true. It does not see the table. An app can claim that any order is
the largest, as it can write anything in its window.

**A late answer.** An app can answer a new read while it still works on an old search. So the answer to the old
question can come after that to the new one. Its number fits nothing any more, and it is dropped.

### What a lock does

When the person locks the screen, `logind` tells `appd` and waits for its answer. `appd` then drops the read
(`Clients::lock`), and only after that it says "locked". While the screen is locked each request gets
`NotNow`.

One case is left. `windowd` says "in front", and while that answer is on its way the person locks
the screen. `appd` handles one message at a time, so it would send the part and read the message of
`logind` afterwards. So after each answer of `windowd` it looks whether anything waits on the channel from
`logind`. If something does, the answer is `NotNow`. That can be another message than a lock, as
one that tells of a planned shutdown. Then a read is refused that would have been fine, and the reader
can ask again.

A logout and a shutdown come on another channel, the ending channel. When `appd` prepares one it drops
the read at once (`Driver::end_request`), and each request gets `NotNow` until the end is called off. It
does not look at that channel after an answer of `windowd`. So a part can still go out while such a
request waits to be handled. That does no harm: the screen is not locked, and the person still has the
reader before them.

### Which windows there are

The list is simpler. `windowd` makes it, and only if the window of the asker is in front at that moment
(D7m). `appd` adds what `windowd` does not know: the name of the app from its manifest, whether it can
describe itself, and the generation, with which the window is read later. A program that somebody has
started in a terminal opens its window without `appd`. It is called "a program in a terminal", and
cannot be read.

Nothing of the list is kept. If the reader asks for a window later, `appd` looks for it among the programs
that run then.

### How often

An app needs time to describe itself: about 6 ms for a window of 5,000 elements. That is taken from the
time in which it draws and answers the person. A reader that asks without end would make every other app
slow.

So `appd` asks apps for 48 descriptions and searches together in any ten seconds, and answers `Busy` after
that. For descriptions that is about 3 % of an app's time. A search can take longer, and it is the app's part
to let the person go first. A list has 8 windows at most, so a person who opens the
assistant and presses Enter four times does not get there, even if all windows are read each time. Requests
that end before an app is asked do not count.

## What can go wrong

| What happens | The reader gets | What is left |
| --- | --- | --- |
| The program may not read windows | `Denied` | Nothing was begun |
| The window is closed, or its app ends meanwhile | `Gone` | Nothing |
| The app has never said that it can describe itself, or for a search that it can search | `NotDescribed`, and the app is not asked | Nothing was begun |
| The app says that its window is minimised, on another desktop or without a picture so far | `NotNow` | Nothing |
| The app is silent, or takes no messages | `NoAnswer`, after a second at most, and for a search after three | One open question more. A late answer is dropped |
| The app owes eight answers | `NoAnswer`, and the app is not asked | Nothing was begun |
| The app sends nonsense, or more rows than were asked for | `Bad` | The app runs on |
| Another window, or a menu of the reader's own, is in front | `NotNow` | Nothing |
| The screen is locked, or the session ends | `NotNow` | Nothing |
| `windowd` does not answer in half a second | `NotNow` | Nothing. `appd` has waited that long |
| 48 windows were read or searched in the last ten seconds | `Busy` | |
| The reader asks something new | The answer to the new question alone | One open question more, if the app had not answered. A late answer is dropped |
| The reader ends | | Nothing |

## Invariants

- **D7u** is the rule of this chapter: who may read, when, and what is kept.
- **D7m** says who gets a list of the windows, and that it is made only for the window in front.
- **D7j** says how a program becomes a sealed app, and that a copy has none of its rights.
- **D7h** says what a window tells, and that all of it is a claim of the app.

[All are here](../../invariants.md).

## What it costs, and what was left out

`appd` holds a description of at most 1 MiB, for three seconds at most: as parts, for a moment as a
`Snapshot`, and then as new parts. Checking and writing it takes time in which `appd` does nothing else,
most of it at the last part:

| A description | Parts | Longest step | Memory at most | Kept until it is fetched |
| --- | --- | --- | --- | --- |
| 200 rows, 12 KiB | 1 | 0.04 ms | 0.1 MB | nothing |
| 4,000 rows, 231 KiB | 5 | 1 ms | 1.8 MB | 0.3 MB |
| 4,096 elements, 937 KiB | 20 | 1 ms | 3.4 MB | 1.3 MB |

These are of `reads.rs` alone, on 25 December 2026, in a release build on the Mac of a developer. In Sumi
nobody has measured it.

The answer to a search has at most 1 MiB too, and `appd` holds it for six seconds at most: 3 for the first
part, 1 for the others, 2 for the reader. Of many small cells it takes much more memory while it is
checked, as each cell is a text of its own then. Measured in the same way on 26 December 2026:

| An answer | Parts | Longest step | Memory at most | Kept until it is fetched |
| --- | --- | --- | --- | --- |
| A page: 50 rows of 8 columns, 9 KiB | 1 | 0.02 ms | 0.05 MB | nothing |
| 20,000 rows of 2 columns, 586 KiB | 13 | 1.8 ms | 6.2 MB | 0.6 MB |
| 20,000 rows of 16 empty cells, 938 KiB | 20 | 5.4 ms | 15.7 MB | 0.9 MB |

The last row records a measurement before the cell limit. Today an answer with 320,000 cells is
refused before the cells are read. An answer can have at most 100,000 cells, even when every one is
empty. At 16 columns that permits 6,250 rows. See `too_many_cells_are_refused_before_they_are_read`
and `rows_with_many_cells_are_kept_as_far_as_they_have_room`.

Other ways were considered:

- **Pass each part on as it comes.** It needs less memory. But then the reader has a part of a
  description that turns out to be wrong, and `appd` cannot write anew what it has not read to its end.
- **Ask `windowd` once for each read.** It saves a question for each part. A description of many parts
  would then go on for up to two seconds behind another window.
- **Ask the person each time.** They have opened the assistant and have it before them. A question at each
  look would soon be answered without reading it. The window shows instead what it has seen, before
  anything is sent.

Only the reader's main window counts as in front. A reader with several windows could not read from the
others. Kokoro has one.

## Summary

Kokoro learned what "these" are because it came with the system, was in front, and the print shop
gave a description of the right form. Take away any of the three, and it gets one word that says why. No
step waits for an app, and each step asks again what could have changed.

**Implementation.** Start with `Reads::message` in `user-std/appd/src/reads.rs`. All decisions are there.
What it has to ask the system is the trait `Outside`, which `driver/desktop/clients.rs` fills in with the
channels and with `windowd`. The other ends are
`user-std/kami/src/runtime/describing.rs`, where an app answers, and `reading.rs` beside it, where a
reader asks.

**Evidence.** `user-std/appd/src/reads/tests.rs` runs all of `reads.rs`. What builds only for Sumi has
no test that runs it: six tests read its text. In a guest `cargo xtask kokoro-check` runs it: Kokoro reads
the terminal's window. No check in a guest has a refusal, a lock during a read, or a program that sends nonsense.

**Further reading.**

- [How a window describes itself](../kami/describing-windows.md).
- The [assistant design](../../superpowers/specs/2026-12-23-assistant-design.md), section 4, on what the
  assistant may see.
