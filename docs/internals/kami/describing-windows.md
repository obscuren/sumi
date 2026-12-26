---
title: How a window describes itself
description: How Kami turns a window into a checked description, keeps private parts out of it, and says whether anything changed.
audience: internals
subsystem: kami
topic: describing-windows
status: current
verified_at: "3066bec45927e33dc5da187db9a98cf1bce7c7c1"
order: 20
sources:
  - user-std/kami/src/describe.rs
  - user-std/kami/src/describe/tests.rs
  - user-std/kami/src/menu.rs
  - user-std/kami/src/runtime.rs
  - user-std/kami/src/runtime/auxiliary.rs
  - user-std/kami/src/runtime/clipboard.rs
  - user-std/kami/src/runtime/clipboard/tests.rs
  - user-std/kami/src/runtime/describing.rs
  - user-std/kami/src/runtime/describing/tests.rs
  - user-std/kami/src/runtime/finding.rs
  - user-std/kami/src/runtime/finding/tests.rs
  - user-std/sumi-exchange/src/find/tests.rs
  - user-std/kami/src/runtime/draw.rs
  - user-std/kami/src/runtime/reading.rs
  - user-std/kami/src/runtime/strip.rs
  - user-std/kami/src/runtime/strip/tests.rs
  - user-std/kami/tests/views.rs
  - user-std/sumi-ui/src/scrollbar.rs
  - user-std/sumi-ui/src/semantics.rs
  - user-std/sumi-ui/src/semantics/search.rs
  - user-std/sumi-ui/src/semantics/tests/field.rs
  - user-std/sumi-ui/src/semantics/tests/flow.rs
  - user-std/sumi-ui/src/semantics/tests/table.rs
  - user-std/sumi-ui/src/table.rs
  - user-std/sumi-ui/src/command.rs
  - user-std/sumi-ui/src/lib.rs
  - user-std/sumi-ui/src/edit.rs
  - user-std/sumi-ui/src/flow.rs
  - user-std/sumi-ui/src/texts.rs
  - user-std/sumi-ui/src/pictures.rs
  - user-std/sumi-exchange/src/semantics.rs
  - user-std/sumi-exchange/src/semantics/parts.rs
  - user-std/sumi-exchange/src/semantics/text.rs
  - user-std/sumi-exchange/src/semantics/tests.rs
  - user-std/sumi-exchange/src/find.rs
  - user-std/sumi-exchange/src/find/engine.rs
  - user-std/sumi-exchange/src/wire.rs
  - user-std/sumi/src/clipboard.rs
  - user-std/appd/src/exchange.rs
  - user-std/appd/src/driver/desktop/clients.rs
  - user-std/sumi-window/src/strip.rs
  - user-std/windowd/src/layers.rs
  - user-std/suzuri/src/describe.rs
  - user-std/suzuri/src/lib.rs
---

# How a window describes itself

A window of a print shop shows an order, a field for a note, and in a corner what the shop
earns with it. An assistant should be able to say which order is open. Nobody but the owner
should learn the margin, and not even that it just changed.

So the window needs a second form beside its pixels: a *description*, with the elements,
what is selected and what can be done. This chapter explains how Kami makes one, and why it
takes more care than walking through a tree and writing down what is there.

**Prerequisites.** You should know [how Kami keeps the elements of a
window](layout-and-measuring.md), and what a hash is. [Describe your
window](../../developers/kami/describing-your-window.md) shows what an app adds.

**After reading this chapter you should be able to:**

- follow a description from the request to the checked result, in the right order;
- say why an element's number in it is not its id in the window;
- say what raises the revision, and why its hash has random keys;
- say why both `fit` and `check` exist, and which side runs which;
- say when an app refuses to describe a window, and why it hands out one part at a time;
- find the code and the tests that hold invariant D7h.

**What is there, and what is not.** The app's side is built: `Scene::describe` returns a
checked description, the format can cut it into messages and put them together, `text`
prints it, and an app [answers when it is asked](#how-an-app-is-asked). What this page says of
tables holds for Kami's `Table`, which is `Kind::Table` in `sumi-ui`.

`appd`, the session broker, is the way between. It notes which apps can answer, takes the questions of a
reader, asks the app, checks what comes and passes it on. For the list of the windows it asks `windowd`
([D7m](../../invariants.md)). A Kami app has the side that asks too, `Reader`. **Only Kokoro gets an answer.**
Any other app gets `Denied`. [How a program reads another window](../desktop/reading-a-window.md) follows a
question through all of this. In a guest Kokoro has read the terminal's window (`kokoro-check`). There it also asked
Print Shop, a Kami app, and the check does not look at that answer.
`appd` has an older path between two programs (`Route` in `exchange.rs`), and only its boot tests use it.

**Suzuri answers too.** The terminal window does not use Kami, so it has a small `Describing` of its own
(`user-std/suzuri/src/describe.rs`). It gives the same answers at the same moments and uses the same
`Snapshot`, `fit` and `check`. It has no tree to walk: it tells the title, the folder and the selected
output that is in view, and says of all other output only that it is not told. That always fits in one
part, so it keeps nothing for a later question. [Limits of a window
description](../../reference/kami/description-limits.md#a-terminal) lists what it tells.

## The problem: two sides that do not trust each other

- **The reader does not trust the app.** An app can be broken or hostile. It can send a tree
  that goes in a circle, a million elements, or a name that looks like an instruction.
- **The app does not trust the reader** with everything. What is private must not get out.
  That is more than leaving out a text. A number that counts elements tells how many there
  are. A revision that goes up tells that something changed. A sign that something was left
  out tells that there was something.

The second kind is easy to miss, because nothing secret is written anywhere. Such a sign is
called a *side channel*.

## The model: collect little, then check

The safest way to keep something out of a text is never to have it in hand. So the rule for
what is hidden is:

1. **Do not look.** The walk through the tree stops at a private part. The app is not even
   asked about it.
2. **Name what may be said, and not what may not.** What is allowed of a hidden element is
   one short list. A field that somebody adds to the format later is forbidden until it is
   put on that list.
3. **Check at the end, by the same list,** on both sides. A mistake in step 1 is then
   refused, and not sent.

## Sumi's design

Three crates share the work:

| Crate | Part |
| --- | --- |
| `kami` | `Scene::describe`: brings the window up to date, asks the app what it adds, logs its mistakes |
| `sumi-ui` | `Tree::describe`: walks the elements, gives numbers, works out the revision |
| `sumi-exchange` | `Snapshot`: the format, with `fit`, `check`, the messages and the text |

```mermaid
flowchart TD
    A["Scene::describe"] --> B["update: views, layout"]
    B --> C["walk the elements on their places:<br/>number, role, texts, what the app adds"]
    C --> D["the window as a whole:<br/>open thing, subject, commands"]
    D --> E["drop a subject that may not be told"]
    E --> F["revision: compare the sum of the content"]
    F --> G["fit: cut what is too much"]
    G --> H["check: refuse what breaks a rule"]
    H --> I["log the app's mistakes"]
```

**Figure 1. The order of a description.** Each step needs what the one before it made. The
subject names an element by its number, so the numbers come first. The revision counts the
content before it is cut, so that the cut does not change it.

Nothing is prepared ahead. Unless somebody asks, a description costs nothing
(`nothing_is_described_unasked`).

### Numbers

Each element in a description has a number, so that a later request can name it. The window
has ids for its elements already. They are not used, because they count: if the note has id
7 and the next button id 12, there are four elements between, and they must be private.

So `Names` gives numbers of its own, and only to elements that are told.

- The root always has 1. The others get the next free number when they are first listed.
- An element keeps its number as long as every description lists it.
- No number is given twice, so an old number never means another element. After about four
  billion there are none left, and the window has no description any more. It works on.

**A stand-in for a private part.** The reader should see that something is there, or an
assistant would say "that is all there is". So a private part has one node with its role. It
gets no number of its own. That would show whether it is still the same one, or that a part
went and another came. Its number is made from that of its parent *p* and its place *n*
among the private parts of that parent, from 1: *p* · 2³² + *n*. So the first private part
in element 5 always has the same number, whatever it is.

Rows of a list and parts of a drawing get numbers in the same way, as they are no elements
either. In a table the columns come first, from 1, and the row at place *n*, counted from 0,
has *n* + 17, as there can be 16 columns. So a row keeps its number while the table scrolls,
and gets another one when the table is sorted. Its key stays. All of these numbers are above
2³² and `Names::element` knows none of them, so nothing can be done with them.

### What a private part still tells

The stand-in tells that the part is there, its exact role, and in and between which elements
it stands. The role can be `Secret`, `Checkbox` or `Dialog` as well as `Group`. A tab counts as
a button, as what makes it a tab is not asked. And as each part has a stand-in, they can be
counted.

Other signs do not come from the stand-in, but from what is around it. These are known:

- **The size.** What is around the part moves when it grows. And `position.of` of a `Scroll` is
  how far it can be scrolled in pixels, plus 1. That includes what is private in it, so a
  reader can work out about how many lines there are. The printed text has only a percentage.
- **The scrolling.** Every `Scroll` around an element moves to show it when it gets the
  focus or somebody types in it (`Tree::reveal`). When the window or its letters get another size, it moves
  too, to keep the element with the focus in view if that was wholly in view or filled the view
  (`Tree::keep_revealed`). A `Scroll` that is at the end that it follows does not. In a list it shows the chosen row, and in
  a table the row that keys go on from, also when an arrow key moves on. It does so also if
  the element is private or a password field. The position is published. With many private
  buttons in a `Scroll` it tells which one has the focus, and with a private list about
  which row is chosen. No committed test covers this.
- **A first picture.** Its size or its scrolling can bring a list into view, and [that can raise the
  revision](#the-revision).
- **The focus that is gone.** If it was on an element that is told and is now on none, it is
  probably in a private part.
- **Shared state.** An element outside that shares its state with a private one, such as a
  radio button of the same group, changes with it. That raises the revision.
- **The strip about a lost copy or paste.** It is told also if that was in a private part or a password
  field, and raises the revision when it comes and goes. It goes early when a later copy or paste of
  that kind goes through, so a reader learns that this one worked. Its place tells a little of what has
  the focus, of a dialog or a menu, or of [what a press waits
  for](rows-and-clicks.md#a-press-only-for-what-was-seen). At the top edge it says that one of these is
  near the bottom edge. If it has only the height of its first sentence, they are near both edges. If
  there is no place for it any more, such as when Tab moves the focus to an element that reaches both
  edges, it is not told, and that raises the revision too. No key takes it away as such. Nothing of the
  text is told.

Why not leave out the position? The places of the elements around it move with it, so they
would tell the same. Without all places a reader could not point at anything. So this stays,
and an app that cannot accept it marks the outermost `Scroll` around it private. An inner one
is not enough, as those around it move too. Of a private `Scroll` neither the position, the
length nor what is in it is given.

### What Kami says over the window

After a copy or a paste that came to nothing [a strip says
so](rows-and-clicks.md#input-that-waits-for-the-clipboard). It is no element, so the walk does not
find it. `Scene::describe` gives it in `Whole::over`, and `Tree::describe` adds a text with the
value `warning` right behind the root. There it stays if the description is cut. Its number is one
that no element and no private part can have. If the root is private, it is left out like all else.
It always has all its words, also if there was only room for the first sentence. If there is no room
at all, it is not told either. A reader cannot tell it from a `Text::status` of the app.

### Out of sight

What is scrolled away has no place on the screen, and comes last. Three things are replaced
by their length: the content of a `Text` or a `Paragraph`, the text of a field, and the values in a
drawing. The rows of a list or a table that are out of view are not given at all, only the
number of all rows (`rows`). So that such a row is selected is seen only if the subject names
it. Labels, the names of columns, descriptions, things, states, a progress, the word of a
status and what the subject names are given, within the limits. So of a field or a `Paragraph` out of
sight the selected text is given, if it is the subject. The person marked it, so they mean it, also after
they scrolled on.

This goes by element. But an element can be in view and its text only in part. Then only what is in
view is given, and `more` counts the other bytes:

| Text | What is given | Worked out by |
| --- | --- | --- |
| Of a field | The letters in view | `Tree::value_in_view` |
| Of a `Paragraph` | The lines in view, as the app gave them. Of a line that is cut off at a side only the letters in view | `Tree::paragraph_in_view` |
| Of a `Text` or a `Text::status` of more than 256 bytes | The letters in view | `Tree::label_in_view` |
| Of a shorter one | All of it, as soon as any part of the element is in view | The same |

Why not simply a limit in bytes? Most texts that are longer than their field are still short. So such
a limit would nearly always tell what nobody sees. And why is a short `Text` told whole? The
[design](../../superpowers/specs/2026-12-23-kami-elements-design.md) allows "the text that is on
screen or selected", and this is a little more. But a short `Text` is mostly a name, and half a name
misleads more than it protects. A longer one is taken for content.
Names, such as the label of a button, a row or a cell, are given whole, within the limits.

- **The places are those of the painter.** Both ask the same functions where a text stands:
  `edit::place` and `edit::middle` for a field, `Node::text_x` for a label or a line, and
  `Tree::lines_in_view` for the lines. So the description and the picture cannot differ.
- **The box counts, not the ink.** A letter is told whole if any part of its box is in view, also if
  that part is empty. A letter without width at the start or the end of a text counts
  as in view if nothing is cut off there.
- **A line is there or it is not.** `Tree::lines_in_view` leaves out a line that is only partly in view, for
  the painter too. Only if no text in the same scroll area has a whole line with letters in view, it gives
  the lines that are cut (`no_line_is_cut_in_half`). So nobody is told that a view is empty in which a part
  of a text is.
- **Styles are not told.** Of a `Paragraph::rich` a reader gets the plain text. The `- ` that is drawn before
  an item is not in it (`a_rich_text_is_copied_and_told_as_a_plain_one`).
- **A sign stands for what is missing before.** Under the line "Do not" can stand "delete the
  orders". If the person scrolls one line down, the rest says the opposite. So `…` comes in front if
  the start of the text is missing. In a line of a paragraph that is cut off at a side it stands
  where letters are missing, on either side. What is missing after the end has no sign, as `more`
  alone says that. A sign is not counted in `more`, but it takes room in the 4,096 bytes that a value
  may have. A reader cannot tell it from a `…` of the app.
- **The spaces and the line break after a cut line are told with it.** Otherwise its last word would
  run into the first one of the next line.
- **An accent that still waits for its letter is not told,** as it is not in the text yet. It moves
  the letters behind it.
- **The whole text counts for the revision.** So a change out of view raises it, and going to
  another place in the text does not.
- **Asking keeps nothing.** The laid out letters of the last picture are used if they are there
  (`Texts::look`), but no new ones are kept. Otherwise each description could leave some behind,
  until the next picture. For a text out of view nothing is laid out.

### The subject

What does the person mean by "this"? The app can say so. If it does not, the tree remembers
which list or table and which field last had the focus, and which of the two later
(`selected_in`). A `Paragraph` in which something is selected counts as a field here. The later one
counts, or if nothing is selected in it, the other. The focus itself would be a bad answer: a
person selects a row and then goes to a button, or into the assistant's own window.

If nothing is selected in the list or table that last had the focus, or none had it, the only one
with something selected takes its place. A selected text in the field goes before it. If there are
several, only the focus could say which one is meant, so there is none. Private ones are not
counted.

**Such a list or table has to have been on the screen.** Nobody means what they never saw. So each
picture that the tree remembers also holds the lists and tables that a person has seen once it is on
the screen: its own, and those of the pictures before that are still in the window (`Shown::lists`
in `pictures.rs`). The one on the screen decides:

- A picture on its way does not count yet. One that the desktop refused or dropped adds nothing.
- Where the list is scrolled to now does not count. Otherwise "this" would change by scrolling, by
  the size of the window, and by a private part that moves what is around it.
- It is over when the list leaves the window. One in another container has another id, and so is
  another list. One without a key at the same place on another page has the same id, and is taken
  for the old one.
- If nobody tells what becomes of the pictures, as in a test, the one painted last counts.
- A description lays the window out but paints nothing. So asking does not change the answer.

A focus in a private part is not remembered, so it cannot push out what counted before. A
subject that names an element in a private part, a password field, or nothing that is told,
becomes `Nothing`. That happens *before* the revision, or the revision would tell of it.

### The revision

A reader that has a description wants to know whether a newer one says something else.
`revision` starts at 1, and goes up if the content is another one than in the description
before.

| Of | Counts | Does not count |
| --- | --- | --- |
| An element | Its number, role, label, value, description, thing and states, how many rows it has, whether it is disabled. Texts count whole, also out of sight | Its place and size, how far it is scrolled, how much of it is given, the focus |
| What is in an element | Which elements and private parts, in order | |
| The rows of a list | The key and label of each, and whether it is selected, also out of sight | Their order |
| The columns of a table | Name and order | The mark for how it is sorted |
| The rows of a table | The version that the app gives, and the keys of the selected rows that are there | Their order |
| The parts of a drawing | All that the app says of them, in order, also of those after the first 256 | |
| A private part | That it is there, its role, its place among the others | Anything in it |
| A password field | Its label, whether it is required or disabled | Its text, the length, the caret |
| The subject, from the app | The element, how many are selected, and the items in order, or the text. If it is in a field, also where the selection is | |
| The subject, from a list or a table | The element and how many are selected. The rows count already | The order of the items, and which 64 of more are given |
| The subject, from a field or a `Paragraph` | The selected text and where it is | |
| The strip about a lost copy or paste | That it is there and what it says | Its place |
| The open thing, the commands | All that is said of them, in order, also of commands that are not given | |

What an element can be asked for (`actions`) does not count either. It follows from what
does count, and from whether there is something to scroll, which is a size.

A focus move raises the revision only if it changes what "this" is. A picture can do that too, once
each time a list or table with something selected comes into the window: the first picture that
shows it. Then the list becomes "this", or is one too many for that.

Two private parts with the same role can change places, and the revision stays. Nobody can
tell from outside which is which, so the description is the same too.

Nothing in a private part raises it by itself, only that such a part comes, goes, moves among the
others or gets another role. What is typed in a password field does not raise it either. There are
two exceptions:

- A private part gains or loses an element with the key that the app's `subject` names. Then that
  key names nothing any more, or does again. An app avoids this by using a key once.
- A private part or a password field brings a list or table with something selected into its first
  picture, by its size or by scrolling. That counts as any first picture does. It tells only that
  the list was shown. No committed test covers a private part that scrolls.

With an equal revision the content is the same. But what of it is given, its places, the
order of rows and the focus can differ. So the newer description replaces the older one
whole.

That goes for the selected rows too. If somebody sorts a table, the subject lists them in the
new order, and of more than 64 it gives other ones. A request to do something with an element names it by
its number and not by its place, so an older one still means the same element.

**Rows that nobody reads.** A table can have 50,000 rows, and Kami reads only those on the
screen. So it cannot compare the others. Instead the app gives a `Version` with its rows. It
stands for all they say, in whatever order. `Version::new` never gives the same one twice in a
program, so two folders cannot have the same by accident. Rows that only were sorted keep
their version, and so do the same rows in another `Rc`. That the version changes with the
content is a promise of the app. If it changes a text and keeps the version, the revision
stays, and such a request that was made for the old content is accepted.

**How it is found.** Keeping the whole content to compare would take memory for a second
copy. So `Content` keeps one number of 64 bits. Each fact, such as "element 5 is a field
named Note with this text", is hashed alone, and the hashes are *added*. A sum does not
depend on the order, so sorting a list changes nothing. Where the order does count, as for
elements, it is a fact of its own: "in element 1 are 5, 8 and 6".

**Why the hash has random keys.** Adding has a weakness. Whoever knows the hash can look for
other texts with the same sum, and there are quick ways to do it. In a review it took 0.35 s
with fixed keys. Who chooses texts in a window? Anyone who can name a file. Such a person
could swap names and the revision would stay, and a reader would think that nothing had
changed. So each window draws its own keys when it starts (`RandomState`). They never leave
the app, and without them there is nothing to calculate with
(`the_sum_of_the_same_content_is_another_one_in_another_window`).

Two different contents can still have the same sum by chance, about once in 2⁶⁴ comparisons.

### `fit` and `check`

Both know the [limits](../../reference/kami/description-limits.md).

- **`fit` repairs.** It runs in the app, on an honest but perhaps very large window. It
  takes away what is hidden, silently. Then it cuts from the end, and says so with
  `cut_short` and with true totals.
- **`check` refuses.** It repairs nothing, because a reader must not guess what a wrong
  description meant. It runs in the app before anything is written, and in the reader after
  the last part has come.

What `check` accepts, `fit` leaves as it is. What `fit` returns, `check` accepts, for every
window with a right `Surface`. A random test builds broken windows to hold that
(`whatever_an_app_builds_is_accepted_after_fit`).

`fit` takes away hidden things first, before it cuts anything. In the other order a long
private text would push a public one over a limit, and a reader could see from the cut that
it was there.

What is on screen comes first in the list, so a cut takes what is out of sight.

One cut is noted after `fit`: a drawing with more than 256 parts. If `fit` heard of it
before, it would think that an element is missing from the list because it was cut. It would
then keep a subject that names an unknown element, when it should drop it.

### On the way

`Snapshot::parts` writes messages of at most 48 KiB, each with whole records, so no text is
split between two. `Assembler` puts them together. It holds at most one set of parts and 1
MiB, checks each length before it copies, and drops everything after the first mistake. A
reader makes a new one for each read, because two answers can have the same revision. It has
no clock: whoever waits for the next part decides how long.

A record of an unknown kind from 128 on is skipped. So a later version can add something
that older readers may miss. Any other unknown record is refused.

### How an app is asked

An app has a channel to `appd` already, for the clipboard. Requests for a description come the same
way (`user-std/sumi-exchange/src/wire.rs`):

| Message | From | Says |
| --- | --- | --- |
| `Describes` | The app, once at its start | It answers the next message. `appd` must not send it to a program that has not said this, as an older one does not know it |
| `Describe(serial, window, part)` | `appd`, for [a program that may read windows](../desktop/reading-a-window.md) | Which part of the description of this window is wanted. Part 0 asks for a new description. The others are of that one, under the same serial |
| `Described(serial, bytes)` | The app | That part. How many there are is in it |
| `ReadFailed(serial, why)` | The app | There is none |

`Describing::answer` in `user-std/kami/src/runtime/describing.rs` decides what an app says.

**Why one part at a time?** 1 MiB at once would fill the channel, which the clipboard needs too. But
then the window can change between two parts, and they must be of one description. So part 0 makes all
of them, and the app keeps them until the last one is fetched. A reader may never come for the rest.
So they are kept for no more than two seconds from part 0, and to fetch one does not make that longer.
There is never more than one description, of at most 1 MiB. If one part is all of it, nothing is
kept.

**When there is none:**

| Answer | Reason |
| --- | --- |
| `Gone` | The app has no such window, or it is closed, or the app is ready to end |
| `NotNow` | The window is not on the desktop that is shown, or it has no size or no picture yet, or the main window still waits for the document that the app was opened with |
| `NotDescribed` | The window cannot be laid out or described |
| `NoAnswer` | This part is not kept: two seconds are over, the serial or the window is another one, or there is no such part |

After each of these nothing is kept.

**Only a window on the desktop that is shown.** `windowd` tells each window how it stands (`Activity`), from its
first picture on:

| `main_visibility` | When | Is it told? |
| --- | --- | --- |
| `VISIBLE` | Some of it is on the screen | Yes |
| `OBSCURED` | It is on this desktop, wholly behind others | Yes |
| `OFF_DESK` | It is minimised or on another desktop. All windows, while the screen is locked or a question of the system has it | No |

The app looks at this again for each part, and forgets the description as soon as it hears `OFF_DESK`
(`Describing::hidden`), also if the window comes back at once. A window beside the main one can have events that
the app has not read yet. One of them can say `OFF_DESK`, so it does not count as on the desktop until they are
read.

A covered window is told because the reader often covers it itself, and the person can bring it to the front at
any time. For input it counts as hidden all the same: `scene.cancel()` ends a press and closes a menu at
`OBSCURED` too. "In view" in this chapter means not scrolled away or cut off, whatever lies over the window.

**A covered window is told as it is now, not as in its last picture.** `windowd` refuses its pictures, but its
app goes on: it hears of a new size, and each turn of its loop brings the layout up to date (`draw`), as does
each request (`Scene::update`). So texts, rows and places fit together and are those of the moment. The person may
not have seen them yet. Two things go by pictures all the same. A list that came while the window was
covered has been in no picture, so it does not become the subject by itself. And Suzuri tells a selection only
if the same text still stands there, which it compares with the output of the moment.

**A window that opened wholly behind others is told too**, as in a restored session. `windowd` has taken its first
picture, so it stands on the desktop as `OBSCURED`, though nobody has seen it. Its name is in the list of windows, and
whoever asks shows that name first.

An app can only go by what it has heard. A message that the window has left the desktop can still be on its way
when it answers. So before each part goes out, `appd` asks once more whether the reader is in front and nothing is
locked, see [Reading a window](../desktop/reading-a-window.md). It does not ask whether the window itself was
minimised in that moment.

**A request changes nothing for the person.** The window is brought up to date first, as before each
input, and what that makes is still painted. A request does not wait for input that waits, such as
the letters after a paste, and does not run it either: the description has the window as it is before
the paste. It is sorted out before anything of the clipboard is looked at (`Clipboard::receive`), so
it does not end a drag.

If there is no room in the channel for an answer, it is dropped, and the app goes on.

### How a table is searched

A description of a table has the rows in view. For all others `appd` can ask with `Find`, if the app has said
`Finds` at its start. The app answers with `Found`, part by part like a description, and only when it would
describe the window at that moment. `Finding` in `user-std/kami/src/runtime/finding.rs` does this.

**The problem is time.** To describe a window is one piece of work. To look at 20,000 rows can take longer than a
person waits for a letter that they typed. So a search is done in slices:

1. The loop takes input, events and messages first. Only when it would wait, it gives the search a slice.
2. The slice looks whether the window is still on the desktop and the table still the same.
3. It looks at one row after the other, and reads the clock after each. After 4 ms it stops. So it is late by one row at
   most, however long the app takes for one.
4. After 2.5 seconds in all the search ends with what it has. The answer then says that it is not complete, and has no
   largest row and no sum.

**The rows are those from when the search began.** The app gives a table its rows in an `Rc` and never changes them
there. `Searched` holds that `Rc`, so it cannot meet a row twice after the person sorted. But if the
[version](#the-revision) is another one, the rows say something else now, and an answer would be about rows that are
gone. Then the search ends with `Changed`, and the reader can ask again.

A condition with an amount says what the column counted when it was made. If the column counts something else now, such
as yen, the answer is `Changed` before the first row is looked at.

**There is one search at a time.** A new one ends the old one, which gets `NoAnswer`. Each question has exactly one
answer, as `appd` counts those that an app owes. When the window leaves the desktop, the search ends with `NotNow`, and
a part that was made and has not gone out yet is not sent (`Finding::hidden`).

**A private column** is left out where the description is made and where the search begins, by the same function
(`Table::told`). The columns after it take the next numbers, so no number is missing. What cannot be left
out is its place: the others have true `bounds`, and there is a gap between them. False ones would send a click to the wrong
place.

The search itself is `Engine` in `user-std/sumi-exchange/src/find/engine.rs`. It knows nothing of windows. Text is never read as a
number: only the app can say what a cell is worth (`Rows::amount`), and what it does not say is counted as unknown.

Sorting a column of text can cost more memory than the whole table. A table can make each cell only
when asked, and a letter can grow when put in lower case. The engine allows 2 MiB for the lower-case
keys it keeps to sort rows. If collecting all matches would pass that limit, it gives up `keep` and
retains only the best rows through the end of the requested page. Even that can be too much when
`skip` is large. Then the search stops as it would at the time limit, without a sorted page or totals.

### Texts

Every text comes from the app, or from whoever it got it from. `text` prints it in quotes
and on one line, with [some characters
replaced](../../reference/kami/description-text.md#how-a-text-is-quoted). In the code, words
of Sumi and texts of the app go through two different functions of a small type (`Out`). The
first takes only words that are written in the program, so a text of the app cannot take
that way.

## A worked example

The window from the start has these elements. The ids are only an example.

| Id | Element | Private |
| --- | --- | --- |
| 1 | The column around everything | |
| 2 | The app's column | |
| 3 | The text `Order 1042` | |
| 4 | A row, with 5 and 6 in it: `Our margin`, `41 percent` | yes |
| 7 | The field `Note`, empty | |

1. **Update.** The window is up to date, so nothing is built.
2. **The walk.** The columns get the numbers 1 and 2, the text 3. Element 4 is private: it
   becomes a node with the role `Group` and the number 2 · 2³² + 1 = 8589934593. Its two
   texts are not looked at. The field gets the number 4, and not 7. Nobody can see that
   there are three elements between it and the text.
3. **The whole.** The app says nothing. No list or field has had the focus, and there is no list
   with something selected, so the subject is `Nothing`. There are no commands.
4. **The revision.** This is the first description, so it is 1.
5. **`fit` and `check`** find nothing to do.

Printed:

```text
contents:
  text "Order 1042"
  (private part)
  field "Note", empty
```

Now the margin changes to `38 percent`. The next description is the same in every bit,
revision 1 too. Then the order changes to `Order 1043`. The fact about element 3 has another
hash, the sum is another one, and the revision is 2.

If the changed margin made the private row wider, what is around it could move. The places
in the description would change as they do on the screen, and the revision would not.

## Failure

- **The app makes a mistake**, such as a wrong kind or a key that no element has. What is
  wrong is left out, and a [line goes to the error
  output](../../developers/kami/describing-your-window.md#mistakes). For a wrong key the
  line gives no reason, as that can lie in a private part.
- **The window has no size yet, or is closed.** The answer is `Error::NoWindow`, and nothing
  is described.
- **The update fails.** Its error is returned.
- **The app is hostile.** It writes its own messages and skips `fit`. Then `Assembler::push`
  refuses the set, and `text` prints only that the app gave no valid description. A hostile
  app can still lie within the rules: a description is what the app claims.
- **A part gets lost.** The set is dropped, and the reader has to ask again.
- **The reader does not come back** for the rest. The app forgets it after two seconds.

## What it guarantees

[Invariant D7h](../../invariants.md) covers what may leave an editor or a window.

| Rule | Held by | Checked by |
| --- | --- | --- |
| Of a private part itself only the role and the element it is in are given | `Collector::children`, `Node::bare` | `a_private_part_gives_its_role_only`, `hidden_content_is_not_even_collected`, `a_private_or_secret_node_with_anything_else_is_refused` |
| The numbers of the elements do not tell how much is in a private part | `Names`, `within` | `no_id_tells_how_much_is_private`, `a_private_part_does_not_tell_that_it_is_another` |
| What is typed or changed in a private part or a password field is not given and does not raise the revision, except by the first picture of a list | `Content` never gets it | `changing_a_private_part_changes_nothing`, `a_password_or_private_part_does_not_raise_it`, `protected_edits_do_not_even_change_revision`, `what_is_private_can_bring_a_list_into_its_first_picture` |
| What a private part tells raises the revision: that it is there, its role and its place | `Content::private`, `Content::order` | `a_private_part_that_comes_or_goes_counts_and_so_does_its_role`, `the_order_of_elements_counts_and_so_does_where_a_private_part_is` |
| Of a table the version and the selection count, and the order does not | `Content::table` | `a_new_version_or_selection_of_a_table_counts_and_its_order_does_not`, `no_version_is_given_twice` |
| For the description of a private table the app is asked for no row | `Collector::children`, `Tree::tells` | `a_table_takes_part_in_this_like_a_list` |
| A list that nobody saw is not the subject, unless it had the focus | `Tree::was_shown`, `selected_in`, `draw` | `a_list_that_was_never_seen_is_not_this`, `a_list_in_a_picture_that_nobody_saw_is_not_this`, `what_becomes_of_a_picture_decides_whether_its_lists_were_seen`, `scrolling_sizes_and_private_parts_do_not_change_this`, `a_page_that_comes_back_was_not_seen_yet`, `a_list_that_moves_into_another_container_was_not_seen_yet` |
| Nothing is described unasked | `Describing::answer` is the only way out | `an_app_that_was_never_asked_describes_nothing`, `nothing_is_described_unasked` |
| Of a window that is off the desktop nothing is told, nor the rest of what was asked before. A covered one is told | `Describing::part`, `Describing::hidden`, `Shown::new` | `a_window_off_the_desktop_is_not_now`, `off_the_desktop_between_two_parts_is_not_told_further`, `a_window_with_unread_events_does_not_count_as_on_the_desktop`, `a_covered_window_is_told`, `covered_between_two_parts_goes_on`, `a_window_never_shown_is_not_now` |
| All parts are of one description, of which there is one at most, for two seconds | `Kept`, `Describing::expire` | `later_parts_are_of_the_same_description`, `the_parts_are_forgotten_after_two_seconds`, `a_thousand_requests_leave_one_description` |
| A search moves nothing, and input goes first | `Finding::turn`, `Broker::wait` | `find_moves_nothing_on_the_screen`, `input_goes_first_in_a_long_search`, `a_slice_is_over_after_the_row_that_took_too_long`, `a_search_goes_on_only_when_nothing_waits` |
| No answer has rows of two versions | `Tree::still` | `a_changed_table_does_not_mix`, `rows_that_change_in_place_are_changed` |
| Off the desktop a search ends, and nothing of it goes out | `Finding::hidden` | `a_search_off_the_desktop_ends` |
| Of a private column no name and no cell is told, and no search takes it | `Table::told` | `a_private_column_is_told_nowhere`, `a_private_column_is_no_column`, `a_search_finds_no_table_that_is_not_told` |
| A request leaves alone what waits and what is dragged | `Clipboard::receive` | `a_request_for_a_description_does_not_touch_what_waits`, `a_request_for_a_description_does_not_touch_a_drag` |
| A paragraph gives only its lines in view, and of a line that is cut off at a side only the letters. All of its text counts for the revision | `Tree::paragraph_in_view`, `Collector` | `the_text_out_of_sight_is_counted_not_given`, `of_a_line_that_is_cut_at_the_side_only_the_letters_in_view_are_told`, `a_change_of_a_paragraph_out_of_view_makes_another_revision` |
| A `Text` of more than 256 bytes gives only its letters in view | `Tree::label_in_view` | `of_a_long_label_only_the_letters_in_view_are_told`, `a_short_label_is_told_whole_as_soon_as_a_part_of_it_is_in_view` |
| A sign says that something is missing before what is told | `on_a_line`, `Tree::paragraph_in_view` | `a_sign_stands_before_a_text_of_which_the_start_is_missing`, `a_sign_stands_for_the_lines_above`, `a_sign_stands_where_letters_are_missing_at_a_side` |
| A field gives only its letters in view, and all of its text counts for the revision | `Tree::value_in_view`, `Collector` | `a_field_tells_the_letters_that_are_in_view`, `no_letter_is_told_of_which_nothing_is_in_view`, `a_field_tells_what_the_person_scrolled_to`, `a_change_out_of_view_makes_another_revision` |
| A hidden selection is never the subject | `Tree::tells`, `Scene::told` | `a_selection_in_a_private_part_is_no_subject`, `a_subject_that_names_a_hidden_node_is_dropped` |
| A window works the same with a private part | The mark is read only for descriptions | `a_window_works_the_same_with_a_private_part` |
| Any window with any mistake is described and keeps its secrets | All of the above | `any_window_with_any_mistake_is_described_and_keeps_its_secrets` |
| The strip about a lost copy or paste is told, and nothing of the text it was about | `Scene::strip_told`, `Tree::describe` | `a_description_has_it_with_all_of_its_text` |
| A text cannot look like a line of ours | `Out`, `quoted` | `a_hostile_name_stays_one_quoted_string` |

**What no host test runs** is compiled for Sumi only: that a Kami app says `Describes` at its start, that its
loop passes a request on and sends the answer, that it wakes up after the two seconds, and that it
passes on what `windowd` says of its windows. In a guest Kokoro has asked one Kami app,
Print Shop (step 7 of `kokoro-check`), and the check does not look at its answer. Of the loop of Suzuri a
test on the host reads only the text, but in a guest it has answered Kokoro (`kokoro-check`).

**A terminal** has its own difficulty: any program can write at any time, so another text can stand
where the selected one was. Suzuri keeps the text that was selected and compares it before it tells. If
a text is too long to keep, any output ends the selection. Suzuri learns of output from the age of the
terminal (`Bounded::age`), and not from what there is to draw. While a program holds a picture back
(DEC mode 2026), there is nothing to draw, but the output before that is there already. The test
`a_copy_is_always_what_is_shown_as_selected` compares both with a model of the screen, for any output.

It does not guarantee that:

- **an app keeps its own secret.** It can copy a private text into a label, or let a command
  be possible only when the margin is negative.
- **a private part has no effect on what is around it.** Its size moves its neighbours and
  makes a `Scroll` around it longer, and its focus can scroll that area. [What a private part
  still tells](#what-a-private-part-still-tells) has all signs that are known.
- **nobody sees that a private part comes or goes.** That raises the revision.
- **nobody sees that a table has a private column.** There is a gap between the others.
- **a model is not misled** by what a quoted text says.
- **a command does what its sentence says.** No permission may rest on that.

## Costs

**Derived.** A description walks all elements, also those that do not fit in it, because the
revision counts them. It is one pass and one hash for each element and each row of a list. Of a
table the rows on screen are there already. The app is asked only for selected rows out of sight, at
most 64 of them, and once for the key of every row if something is selected. Of a field in view it
goes through the letters that are drawn, at most 4,096 bytes, and of a paragraph through the lines in
view. For whether commands are possible the
app's own `enabled` functions are asked, in the worst case each one in the window.

**Measured** on the host, an Apple M5 Max, in a release build, while other programs were
busy. There is no measurement in a guest.

| | Time |
| --- | --- |
| `Scene::describe`, 5,000 labels and buttons | 2.3 ms |
| `Scene::describe`, a list of 5,000 rows | 0.07 ms |
| The same, all rows selected | 0.23 ms |
| `Tree::describe`, a table of 50,000 rows | 0.004 ms |
| The same, all rows selected | 1.7 ms |
| A description of 15 fields in view with 4,096 bytes each | 1.8 ms |
| A description with a paragraph of 256 KiB | 0.05 ms |
| 1,000 requests for part 0 in a row, 20 buttons, 1 part | 10 ms in all |
| The same, 5,000 buttons, 5 parts | 5.6 ms each |
| `Scene::describe`, 5,000 views that each take all of 60 commands, none possible | 75 to 82 ms |
| `parts` for 5,000 elements, 6 messages with 287 KiB | 0.4 ms |
| `Assembler`, the same | 0.5 ms |
| `text` of 4,096 elements, 851 KB | 2.7 ms |

They come from programs that were written for the measurement and are not kept. The rows
were measured at different points of the work, so do not add them up.

The app answers one request in a turn of its loop. Input and events of the main window go first, so a
key waits for one description at most. The app does not limit how often it is asked. With 5,000
buttons it kept 366 KB between two parts.

## Alternatives considered

- **Read the pixels.** A model can read a picture, but it cannot see what is scrolled away,
  which rows are selected out of view, or what a command does. A private part would be in
  the picture.
- **Leave private parts out without a sign.** Then nobody would know that something is
  missing, and an assistant could say that the window has no margin in it.
- **Let the app write the whole description.** Most apps would not, and those that do would
  forget to change it with the window. The elements know most of it.
- **A mark for texts from outside.** The app would have to set it, and it could lie. So
  every text counts as from outside.
- **Send only what changed.** Less to send, but a reader that missed one would be wrong for
  ever. A whole description repairs any gap.

## Summary

In the example the margin was never looked at. That is why it is not in the text, not in the
numbers, and not in the revision. That there is something private can be seen. What the walk
collects is cut by `fit` until it is small enough, and refused by `check` if any rule is
broken, once on each side. The reader gets what the window says of itself, and can rely on
its form, but not on its truth.

**Implementation.** Start with `Scene::describe` in `user-std/kami/src/describe.rs`. Then
`Tree::describe`, `Collector`, `Names` and `Content` in `user-std/sumi-ui/src/semantics.rs`,
and `Snapshot::fit` and `check` in `user-std/sumi-exchange/src/semantics.rs`. What an app answers is
in `user-std/kami/src/runtime/describing.rs`, and which lines and letters are in view in
`user-std/sumi-ui/src/flow.rs`.

**Evidence.** The host tests of `sumi-exchange`, `sumi-ui` and `kami` named above. In a guest
`kokoro-check` has the terminal describe itself to Kokoro. It also asks Print Shop, a window of Kami, and
does not look at that answer.

**Further reading.**

- [Limits of a window description](../../reference/kami/description-limits.md) and [its
  text](../../reference/kami/description-text.md).
- The [design of Kami's
  elements](../../superpowers/specs/2026-12-23-kami-elements-design.md) and the [assistant
  design](../../superpowers/specs/2026-12-23-assistant-design.md).
