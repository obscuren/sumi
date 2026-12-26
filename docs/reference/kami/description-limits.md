---
title: Limits of a window description
description: Every limit of a description, what happens beyond it, and what may be said of a hidden element.
audience: reference
subsystem: kami
topic: description-limits
status: current
verified_at: "3066bec45927e33dc5da187db9a98cf1bce7c7c1"
order: 10
sources:
  - user-std/sumi-exchange/src/semantics.rs
  - user-std/sumi-exchange/src/semantics/parts.rs
  - user-std/sumi-exchange/src/wire.rs
  - user-std/sumi-exchange/src/open.rs
  - user-std/sumi-ui/src/semantics.rs
  - user-std/sumi-ui/src/command.rs
  - user-std/sumi-ui/src/edit.rs
  - user-std/sumi-ui/src/flow.rs
  - user-std/sumi-ui/src/semantics/tests/field.rs
  - user-std/sumi-ui/src/semantics/tests/flow.rs
  - user-std/kami/src/describe.rs
  - user-std/kami/src/runtime/describing.rs
  - user-std/kami/src/runtime/describing/tests.rs
  - user-std/kami/src/runtime/finding.rs
  - user-std/sumi-exchange/src/find.rs
  - user-std/sumi-exchange/src/find/engine.rs
  - user-std/sumi-exchange/src/find/parts.rs
  - user-std/appd/src/driver/desktop/clients.rs
  - user-std/suzuri/src/describe.rs
  - user-std/sumi-term/src/screen/select.rs
---

# Limits of a window description

A description is a `Snapshot` of `sumi_exchange::semantics`, which an app sees as
`kami::semantics`. It has the elements of one window, the open thing, what is selected, and
the commands that the app exports. [The text of a window description](description-text.md)
shows how it is printed.

A Kami app [answers a request](#when-an-app-is-asked) of `appd`, the desktop's session broker. Of the
programs only Kokoro, the assistant, may ask `appd` for a window. Suzuri, the
terminal window, answers too, though it is no Kami app. [What it tells](#a-terminal) is less.

Two functions deal with the limits:

- **`Snapshot::fit`** runs in the app. It cuts what is too much, and sets `cut_short`. Kami
  always calls it.
- **`Snapshot::check`** changes nothing. It refuses a snapshot that breaks one rule, as a
  whole. It runs in the app before anything is written, and in the reader after everything
  is read.

A length is in bytes of UTF-8. A text is cut at the start of a character, so it can end up
to 3 bytes earlier.

## Texts

| Text | Limit | Beyond it |
| --- | --- | --- |
| Label of an element or a row | 1024 bytes | The end is cut |
| Value, such as that of a drawn part. Of a field or a `Paragraph`: what is in view, see below | 4096 bytes | The end is cut |
| Description of an element | 256 bytes | The end is cut |
| One cell of a row | 1024 bytes | The end is cut |
| Name of a thing | 256 bytes | The end is cut |
| Kind of a thing | 1 to 32 bytes of `a-z`, `0-9`, `.`, `_`, `-` | The whole thing is left out |
| Media type of a thing | 128 bytes, `type/subtype` in small letters, digits, `.`, `+`, `-`, `_`; or empty | The media type is left out |
| Column of a selected item | 64 bytes | The end is cut |
| Label of a command | 256 bytes | `Spec::new` refuses it |
| Sentence of a command | 1 to 256 bytes | `Spec::explain` refuses it |
| Name of an exported action | 1 to 63 bytes of `a-z`, `0-9`, `.`, `_`, `-` | `Spec::exported` refuses it |
| Name of an argument | 1 to 32 bytes | `Spec::argument` refuses it |

The four refusals are `Reject::Invalid`. A label of a command, a sentence or an argument name
with a control character is refused too.

Kami shows the beginning and `…` of a label or a row over 1024 bytes, and `�` for control
characters and marks for the direction of text. The description has the same text. So for these
nothing counts as cut. A cell of a table over 1024 bytes just loses its end, and `more` of its
row counts what is missing.

**Texts in view.** Of a text that can be longer than its place, a description gives only what is in
view. That means not scrolled away or cut off. What is under another window counts as in view:

| Text | What is given |
| --- | --- |
| Of a field, in its value | The letters in view, as they are, without `�` |
| Of a `Paragraph`, in its value | The lines in view, as they are, without `�`. Of a line that is cut off at a side only the letters in view, and the spaces and the line break after it. Where only Kami broke a line there is no line break |
| Of a `Text` or a `Text::status` of more than 256 bytes, in its label | The letters in view |
| Of a shorter one | All of it, if any part of the element is in view |

- `more` says how many bytes there are besides, before and after together.
- **A sign, `…`, stands for what is missing before.** It is the first letter if the start of the text is
  not given. In a line of a `Paragraph` that is cut off at a side it stands where letters are missing,
  on either side, once in each place. There is none for what is missing after the end. `more` does not
  count the signs, but they take room in the 4096 bytes. Nothing tells a sign from a `…` of the app.
- What counts is the box of a letter, and not the ink in it. So a letter is given whole if any part of its
  box is in view, also if that part is empty.
- A line of a `Paragraph` is given only if its whole height is in view, as no other is drawn. If no
  `Paragraph` in the same `Scroll`, or in the window without one, has a whole line with letters in view, the
  lines that are cut are drawn and given.
- The styles of a `Paragraph::rich` are not given, and neither is the `- ` that is drawn before an item.
- An accent that still waits for its letter is not given.

A `Paragraph` shows at most 256 KiB, and then a line `…`. `more` counts what is behind that too. If only
this line is in view, the value is `…`.

A field is `read only` if the app says so, or if its text takes more than 4096 bytes as it is
drawn. A shorter text can reach that too, as each control character takes three bytes on the
screen.

**Keys.** A row, a drawn part and a selected item also have a `key`: the number that the app
gave it, of 64 bits. It is given whole, and nothing in it is cut or hidden. [The printed
text](description-text.md) does not show it. An element has none.

What is cut from the texts of an element is counted in its `more`. What is cut from the
selected things or from a command is not counted. For all of them `cut_short` is set.

## Numbers

| What | Limit | Beyond it |
| --- | --- | --- |
| Elements, rows and drawn parts together | 4096 | Those at the end are left out |
| Levels, each in the one before | 64 | `Tree::add` refuses it, so no window has more |
| Parts of a drawing | 256 | The first 256 are given |
| Selected items | 64 | The first 64 are given. `total` has the true number |
| Cells of an element or a selected item | 16 | The first 16 are given |
| Exported commands | 64 | The first 64 are given. `more_commands` counts the others |
| Arguments of a command | 8 | `Spec::argument` refuses the ninth |
| Size of a window | 16384 × 16384 | The window itself cannot be larger |

What is on screen comes first in the list of elements. So what is out of sight is left out
before anything that a person can see.
That goes for the columns of a table too. Their `id`s rise in the order of the cells, and `columns_first`
puts them back in it. If there are more cells than columns, some of the columns were left out.

Of a list or a table only the rows in view are given, with the number of all rows. That is no cut.

**What the numbers of a column count.** A `Header`, and nothing else, can have a `worth`:

| Part | Limit | Beyond it |
| --- | --- | --- |
| `digits`, how many stand after the point | 0 to 6 | The `worth` is left out |
| `unit` | At most 8 letters, such as `EUR`, or nothing. A sign such as `€` is no letter | The `worth` is left out |

A Kami app that gives one beyond these gets a [line in its error
output](../../developers/kami/describing-your-window.md#mistakes). `cut_short` is not set for it. A column that
[only the person sees](../../developers/kami/table.md#a-column-that-only-the-person-sees) is not in the
description at all. Only a gap between the places of the others shows it.

## Room for what is selected and for the commands

These two limits count a text as it is printed, because some characters get longer there.
`<` takes 1 byte in the app and 6 as `\u{3c}`.

| What | Limit |
| --- | --- |
| The open thing and what is selected, together | 14 KiB |
| All commands | 8 KiB |

A text counts as what is printed between its quotes, and 18 bytes. The open thing, each
selected item, a selected text and each command count another 64 bytes each. Characters that
[the text leaves out](description-text.md#how-a-text-is-quoted) count too, as if they were
printed as `\u{…}`.

- **Too many items.** The first one keeps its thing and loses cells from the end until it
  fits. Then items are given in order until one does not fit.
- **A selected text that is too long.** Its end is cut. `total` has the true length.
- **Too many commands.** They are given in the order in which the app registered them, until
  one does not fit. The others are counted.

## The whole

A description travels in parts:

| What | Limit |
| --- | --- |
| One part | 48 KiB |
| Parts of a description | 32 |
| All parts together | 1 MiB |

If the elements do not fit, those at the end are left out. The receiver (`Assembler`) takes
the parts of one description in order. A part that is missing, doubled, out of order, of
another window or of another revision drops the whole set.

A Kami app hands out one part with each `Described`. The older message `Publish` carries exactly one
part. With it a description that needs more is `TooLarge`.

## When an app is asked

`appd` asks with `Describe`, once for each part, and waits one second for all of them. The app answers
with the part, or with `ReadFailed` and one of these (`ReadError`):

| Error | Meaning |
| --- | --- |
| `Gone` | The app has no such window, or the window is closed, or the app is ready to end |
| `NotNow` | The window is minimised or on another desktop, or the screen is locked or shows a question of the system. Also if the window has no size or no picture yet, or still waits for the document that the app was opened with. A window that is wholly behind others is described |
| `NotDescribed` | The window cannot be laid out or described |
| `NoAnswer` | The app does not have this part, or not any more |

Part 0 makes a new description. The app keeps the other parts for 2 seconds from then, and forgets
them after the last one, after an error, and when the window leaves the desktop. It keeps one description at
most. `ReadError` has three more values, `Denied`, `Bad` and `Busy`, which no app answers with. If one
does, `appd` makes `NoAnswer` of it.

## A search in a table

`appd` asks with `Find`, and the app answers with `Found` or `ReadFailed`. The reasons are those above, and
`NotDescribed` is also that no row of this table can be told. A new search ends the one before with `NoAnswer`.

| What | Limit | Beyond it |
| --- | --- | --- |
| Conditions in a question | 4 | The question is refused |
| Text in a condition | 256 bytes | The question is refused |
| Rows of a page | 50 | The question is refused |
| Rows that are sorted, down to the end of the page | 20,000 | The question is refused |
| Lower-case text held to sort rows | 2 MiB | Only the page is given. If the rows through that page still exceed the limit, `complete` is false and no rows or totals are returned |
| Rows that are looked at | All that the table has, also more than can be reached on the screen | After 2.5 seconds the answer says that it is not complete |
| Columns | The first 16 | They are left out |
| Rows in an answer with `keep` | 20,000 rows, 100,000 cells and 1 MiB with all else | Only the page is given |
| Groups | 20,000, and 1 MiB with all else | `TooManyGroups` |
| Text of a cell | 1024 bytes | The end is cut |

The app searches for 4 milliseconds at a time, and at most one row longer. It keeps the parts of one answer for 2
seconds. For the first part `appd` waits 3 seconds, and 1 more for the others.

## A terminal

Suzuri tells these and nothing else:

| What | As | Limit |
| --- | --- | --- |
| The title of the window | Label of a group, the only element at the top | 1024 bytes |
| One sentence: output is told only where it is selected and in view | Label of a text in that group | |
| The folder, if the title that a program set is `~` or begins with `~/` or `/` | The open thing, of the kind `folder` | 256 bytes |
| The selected output that is in view | A selected text, of the element with the sentence | The room for what is selected, above |

- `…` stands in front if the selection begins above the view. `total` counts all of the selected text, and
  the 3 bytes of that sign if it is there. If it ends below the view, only `total` tells.
- Concealed letters, and letters in the colour of their own background, are spaces. Combining marks are left
  out, as Suzuri does not draw them. `total` counts the text without them.
- The revision counts the title, the folder and all of the selected text, also what is out of view, unless nothing of it is in view any more. It does
  not count other output or scrolling.
- There is always one part. Any other part is `NoAnswer`.
- The window of a program that Suzuri starts alone, such as Doom, does not say `Describes`.

**A password or a key that is selected is told like any other text.**

## When it says `cut_short`

`cut_short` is set if anything is missing that could have been told:

- a text, an item, a cell, a command, a drawn part or an element was cut or left out;
- a thing had a wrong kind or media type;
- a text is out of sight, so only its length is given;
- of a field, a `Paragraph` or a `Text` of more than 256 bytes a part is not in view.

So most windows that scroll are cut short, and those with a text that is longer than its place. It
is **not** set for rows of a list or a table that are out of view, or for anything private. That
something private is kept back is never told that way.

## What is hidden

Of these two nothing else is ever in a description. Both sides check it.

| | Private part | Password field |
| --- | --- | --- |
| That it is there | yes | yes |
| Its exact role. A private tab counts as a `Button` | yes | yes |
| In and between which elements it stands | yes | yes |
| Label | no | yes |
| Place on the screen | no | yes |
| Required | no | yes |
| Disabled, focused | no | yes |
| Its text, or how long it is | no | no |
| Description and thing | no | no |
| What is in it | no | (nothing can be) |

How many private parts an element has can be seen, as each has its own line. A selection in
one of the two is never given. What is around a private part can still [tell something of
it](../../internals/kami/describing-windows.md#what-a-private-part-still-tells). For example,
`position` of a `Scroll` counts the pixels of what is private in it too, so about how large
that is can be worked out.

## Elements out of sight

An element that is scrolled out of view, or has no size, has no `bounds`. Only these are counted
and not given, in `more`: the content of a `Text` or a `Paragraph`, the value of a field, and the
values in a drawing. Rows of a list or a table that are out of view are not given, only the number of all
rows, in `rows`.

All else is given, within the limits: labels, descriptions, things, states, the value of a progress,
the word of a status, and what the subject names, such as the text that a person selected in a field or a
`Paragraph`. An element of which any part is in view gives all
of its text, within the limits. Only a field, a `Paragraph` and a `Text` of more than 256 bytes give
no more than [what is in view](#texts). They have `bounds` also if only an edge is in view and no
letter.

## Roles

| Role | Comes from | A reader may ask for |
| --- | --- | --- |
| `Group` | `Column`, `Row`, `MenuBar` | nothing |
| `Dialog` | `Dialog` | nothing |
| `Text` | `Text::new`, `Text::status`, `Paragraph::new`, `Paragraph::rich` | nothing |
| `Button` | `Button`, a menu in a `MenuBar`, a row of what a search found (`Match`, with what is beside its name as the value), a label in a `TextEditor` (`Chip`) and its `×` | focus, press. Of a label without `press` only focus, and of a `×` only press |
| `Field` | `TextEditor` | focus |
| `Secret` | `Password` | focus |
| `List` | `FileTree` | focus |
| `Table` | `Table` | focus |
| `Row` | A row of a table | nothing |
| `Header` | The name of a column of a table | focus, press. Kami offers it only if the table can sort by it |
| `Canvas` | `Drawing` | press, if it has a label |
| `Item` | A row of a list, a part of a drawing | select, but Kami never offers it |
| `Checkbox`, `Choice` | `Checkbox`, `Radio` | focus, press |
| `Progress` | `Progress` | nothing |
| `Scroll`, `Split` | `Scroll`, `Split` | focus, if there is something to scroll or divide |
| `Tab` | `Tab` | focus, press |
| `Status` | `StatusBar` | nothing |
| `Menu` | Not from a Kami window today, as popup menus are not described | focus |
| `Tree`, `TreeRow`, `Image`, `Code` | No Kami element yet | |

The last column is what the format allows for an element that is enabled. `actions` in the
element says what Kami offers. On the desktop no reader can ask for any of it yet.

## The revision

`revision` starts at 1 and goes up if the content differs from the description before. With
an equal revision the content is the same. But what of it is given, its places, the order of
rows and the focus can differ. So the newer snapshot always replaces the older one whole.
[How a window describes itself](../../internals/kami/describing-windows.md#the-revision)
says what counts.

A request to do something with an element names the revision of the description it was made for.
Whoever takes one describes the window anew first, and refuses it as `Stale` if the revision is
another one. `Publisher::receive` in `sumi-ui` does this. Kami's `Scene` takes no such request yet.

## Errors

`check`, `parts` and `Assembler::push` give one of these:

| Error | Meaning |
| --- | --- |
| `TooLarge` | A length or a number is over its limit |
| `Invalid` | Another rule is broken. For example an element comes before the one it is in, two elements have the focus, two commands have one name, a hidden element says more than it may, or something is missing without `cut_short` |
| `Stale` | From `Assembler::push`: the part is of another window or revision. `check` and `parts` never give it |

`Scene::describe` gives Kami's errors:

| Error | Meaning |
| --- | --- |
| `Error::NoWindow` | The scene has no size yet, or is closed |
| `Error::Control(Invalid)` | The `Surface` has a 0 in it, or the numbers for elements are used up. That is after about four billion. The window works on |

Any other error is one of `Scene::update`, which runs first.

## Related pages

- [The text of a window description](description-text.md)
- [Describe your window](../../developers/kami/describing-your-window.md), for the author of
  an app
