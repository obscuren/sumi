---
title: How a window describes itself
description: How Kami turns a window into a checked description, keeps private parts out of it, and says whether anything changed.
audience: internals
subsystem: kami
topic: describing-windows
status: current
verified_at: "c0140ef693179624005a161b16f3418c61967342"
order: 20
sources:
  - user-std/kami/src/describe.rs
  - user-std/kami/src/describe/tests.rs
  - user-std/kami/src/menu.rs
  - user-std/kami/src/runtime.rs
  - user-std/kami/tests/views.rs
  - user-std/sumi-ui/src/semantics.rs
  - user-std/sumi-ui/src/command.rs
  - user-std/sumi-ui/src/lib.rs
  - user-std/sumi-exchange/src/semantics.rs
  - user-std/sumi-exchange/src/semantics/parts.rs
  - user-std/sumi-exchange/src/semantics/text.rs
  - user-std/sumi-exchange/src/semantics/tests.rs
  - user-std/appd/src/exchange.rs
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
- find the code and the tests that hold invariant D7h.

**What is there, and what is not.** The app's side is built: `Scene::describe` returns a
checked description, the format can cut it into messages and put them together, and `text`
prints it. The way between is missing. Nothing on the desktop asks an app for a description
so far. Only tests do. `appd` has an older path between two programs (`Route` in
`exchange.rs`), and only its boot tests use it.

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
either. All of these are above 2³² and `Names::element` knows none of them, so nothing can
be done with them.

### What a private part still tells

The stand-in tells that the part is there, its exact role, and in and between which elements
it stands. The role can be `Secret`, `Checkbox` or `Dialog` as well as `Group`. A tab counts as
a button, as what makes it a tab is not asked. And as each part has a stand-in, they can be
counted.

Other signs do not come from the stand-in, but from what is around it. These are known:

- **The size.** What is around the part moves when it grows. And `position.of` of a `Scroll` is
  how far it can be scrolled in pixels, plus 1. That includes what is private in it, so a
  reader can work out about how many lines there are. The printed text has only a percentage.
- **The scrolling.** Every `Scroll` around an element moves to show it when it gets the focus
  or somebody types in it (`Tree::reveal`). In a list it shows the chosen row, also when an
  arrow key moves the choice. It does so also if the element is private or a password field.
  The position is published. With many private buttons in a `Scroll` it tells which one has the
  focus, and with a private list about which row is chosen. No committed test covers this.
- **The focus that is gone.** If it was on an element that is told and is now on none, it is
  probably in a private part.
- **Shared state.** An element outside that shares its state with a private one, such as a
  radio button of the same group, changes with it. That raises the revision.

Why not leave out the position? The places of the elements around it move with it, so they
would tell the same. Without all places a reader could not point at anything. So this stays,
and an app that cannot accept it marks the outermost `Scroll` around it private. An inner one
is not enough, as those around it move too. Of a private `Scroll` neither the position, the
length nor what is in it is given.

### Out of sight

What is scrolled away has no place on the screen, and comes last. Three things are replaced
by their length: the content of a `Text`, the text of a field, and the values in a drawing
(`shown`). The rows of a list that are out of view are not given at all, only the number of
all rows (`rows`). So that such a row is selected is seen only if the subject names it.
Labels, descriptions, things, states, a progress, the word of a status and what the subject
names are given, within the limits.

This goes by element. A field of which one line of pixels is in view gives all of its text, up
to 4096 bytes. **That is more than the
[design](../../superpowers/specs/2026-12-23-kami-elements-design.md) says**, which allows "the
text that is on screen or selected". It will be changed before any program can read windows.

### The subject

What does the person mean by "this"? The app can say so. If it does not, the tree remembers
which list and which field last had the focus, and which of the two later (`selected_in`).
The later one counts, or if nothing is selected in it, the other. The focus itself would be
a bad answer: a person selects a row and then goes to a button, or into the assistant's own
window.

A focus in a private part is not remembered, so it cannot push out what counted before. A
subject that names an element in a private part, a password field, or nothing that is told,
becomes `Nothing`. That happens *before* the revision, or the revision would tell of it.

### The revision

A reader that has a description wants to know whether a newer one says something else.
`revision` starts at 1, and goes up if the content is another one than in the description
before.

| It goes up for | It stays for |
| --- | --- |
| Any text, also one that is out of sight | Places on the screen, sizes, scrolling |
| States, things, whether an element is disabled | The focus, unless it changes what "this" is |
| Rows and which of them are selected | The order of rows, and the mark for how they are sorted |
| The order of elements | |
| The open thing, the subject, where in a field a selected word is | |
| Commands, and whether each is possible | |

Nothing in a private part raises it by itself, only that such a part comes or goes, with
one exception: a private part that gains or loses an element with the key that the app's
`subject` names. Then that key names nothing any more, or does again. An app avoids this by
using a key once. Nothing that is typed in a password field raises it.

With an equal revision the content is the same. But what of it is given, its places, the
order of rows and the focus can differ. So the newer description replaces the older one
whole.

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

**Four gaps today.** The description changes and the revision does not if a private part gets
another role, if it gets another place among the elements around it, if a drawing gives its
parts in another order, or if the app names the selected items in another order. All four are
known and will be closed.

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
3. **The whole.** The app says nothing. No list or field has had the focus yet, so the
   subject is `Nothing`. There are no commands.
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

## What it guarantees

[Invariant D7h](../../invariants.md) covers what may leave an editor or a window.

| Rule | Held by | Checked by |
| --- | --- | --- |
| Of a private part itself only the role and the element it is in are given | `Collector::children`, `Node::bare` | `a_private_part_gives_its_role_only`, `hidden_content_is_not_even_collected`, `a_private_or_secret_node_with_anything_else_is_refused` |
| The numbers of the elements do not tell how much is in a private part | `Names`, `within` | `no_id_tells_how_much_is_private`, `a_private_part_does_not_tell_that_it_is_another` |
| What is typed or changed in a private part or a password field is not given and does not raise the revision | `Content` never gets it | `changing_a_private_part_changes_nothing`, `a_password_or_private_part_does_not_raise_it`, `protected_edits_do_not_even_change_revision` |
| A hidden selection is never the subject | `Tree::tells`, `Scene::told` | `a_selection_in_a_private_part_is_no_subject`, `a_subject_that_names_a_hidden_node_is_dropped` |
| A window works the same with a private part | The mark is read only for descriptions | `a_window_works_the_same_with_a_private_part` |
| Any window with any mistake is described and keeps its secrets | All of the above | `any_window_with_any_mistake_is_described_and_keeps_its_secrets` |
| A text cannot look like a line of ours | `Out`, `quoted` | `a_hostile_name_stays_one_quoted_string` |

It does not guarantee that:

- **an app keeps its own secret.** It can copy a private text into a label, or let a command
  be possible only when the margin is negative.
- **a private part has no effect on what is around it.** Its size moves its neighbours and
  makes a `Scroll` around it longer, and its focus can scroll that area. [What a private part
  still tells](#what-a-private-part-still-tells) has all signs that are known.
- **nobody sees that a private part comes or goes.** That raises the revision.
- **a model is not misled** by what a quoted text says.
- **a command does what its sentence says.** No permission may rest on that.

## Costs

**Derived.** A description walks all elements, also those that do not fit in it, because the
revision counts them. It is one pass and one hash for each element and each row. For whether
commands are possible the app's own `enabled` functions are asked, in the worst case each
one in the window.

**Measured** on the host, an Apple M5 Max, in a release build, while other programs were
busy. There is no measurement in a guest.

| | Time |
| --- | --- |
| `Scene::describe`, 5,000 labels and buttons | 2.3 ms |
| `Scene::describe`, a list of 5,000 rows | 0.07 ms |
| The same, all rows selected | 0.23 ms |
| `Scene::describe`, 5,000 views that each take all of 60 commands, none possible | 75 to 82 ms |
| `parts` for 5,000 elements, 6 messages with 287 KiB | 0.4 ms |
| `Assembler`, the same | 0.5 ms |
| `text` of 4,096 elements, 851 KB | 2.7 ms |

They come from programs that were written for the measurement and are not kept. The rows
were measured at different points of the work, so do not add them up.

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
and `Snapshot::fit` and `check` in `user-std/sumi-exchange/src/semantics.rs`.

**Evidence.** The host tests of `sumi-exchange`, `sumi-ui` and `kami` named above. There is
no check in a guest yet that a window of today describes itself to another program.

**Further reading.**

- [Limits of a window description](../../reference/kami/description-limits.md) and [its
  text](../../reference/kami/description-text.md).
- The [design of Kami's
  elements](../../superpowers/specs/2026-12-23-kami-elements-design.md) and the [assistant
  design](../../superpowers/specs/2026-12-23-assistant-design.md).
