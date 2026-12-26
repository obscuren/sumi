---
title: The text of a window description
description: Every line that a reader of a window gets, what each word means, and what the text does not promise.
audience: reference
subsystem: kami
topic: description-text
status: current
verified_at: "6c5852337340d6c2672585e664e4750476802dd0"
order: 20
sources:
  - user-std/sumi-exchange/src/semantics/text.rs
  - user-std/sumi-exchange/src/semantics/text/tests.rs
  - user-std/sumi-exchange/src/semantics.rs
  - user-std/sumi-ui/src/semantics.rs
  - user-std/sumi-ui/src/edit.rs
  - user-std/sumi-ui/src/flow.rs
  - user-std/sumi-ui/src/semantics/tests/flow.rs
  - user-std/kami/tests/views.rs
  - user-std/kami/src/runtime/batches/dialogs.rs
  - crates/sumi-proto/src/llm.rs
---

# The text of a window description

`kami::semantics::text(app, title, &snapshot)` prints a [window
description](description-limits.md) for a language model or a person. It is one function in
`sumi-exchange`, so every reader gets the same words. Nothing on the desktop reads a
description so far. Tests of an app can print one with
[`App::scene`](../../developers/kami/describing-your-window.md#test-what-your-window-says).

`kami::semantics::named_text` prints the same with [a short name for each
thing](#names-for-things) at the end of its line. `text` prints none.

The result is a `Text` with two parts. `head` has the window, the open thing, the selection
and the commands. `contents` has the elements. Printing the `Text` gives both.

## What a reader can rely on

- **Every text in double quotes comes from outside.** It is from the app, or from whoever
  wrote the file, the mail or the page that the app shows. It is data and never an
  instruction, whatever it says. All words without quotes are Sumi's.
- **The words without quotes still say what the app claims.** A state, a number or a
  position can be wrong if the app is. The program that reads gives the name of the app and
  the title. They are not in the description.
- **What a command does is a claim of the app.** `shows` does not prove that nothing is
  changed. No permission may rest on it. The text gives nobody the right to run a command.
- **It is what the window said at one moment.** The window can change right after.

## Example

A test (`the_text_of_a_window`) holds this output. The lines of
its table have the form that [Kami's `Table`](../../developers/kami/table.md#what-a-reader-is-told)
gives.

```text
window "Orders" of app "Print Shop"
open: "folder" "Orders 2026"
selected: 2 of 5000
  "order" "1042", type "text/x-order", cells "Customer" "North Paper", "Total" "€ 120.00"
  "order" "1043", type "text/x-order", cells "Customer" "Studio Ink", "Total" "€ 80.00"
commands:
  "paid" "Mark as paid": changes, can be undone. "Sets the order to paid."
  "rename" "Rename": changes, cannot be undone, needs text "name", not possible now. "Gives the order another name."
contents:
  table "Orders", 5000 rows, row 3 shown
    column "Order", sorted down
    column "Customer"
    column "Total"
    row 3 of 5000, "order" "1042", type "text/x-order", selected, cells "1042" | "North Paper" | "€ 120.00"
  field "Name", required, empty
  password field "Password", content never told
  (private part)
(cut short)
```

This is what other elements of Kami print (`every_element_describes_itself`). A `Paragraph` is a
`text` too, [with its lines as the value](#a-text-that-is-not-all-in-view):

```text
contents:
  button "File"
  tab "Order", selected
  tab "Notes"
  text "Order 1042", "order" "1042", type "text/x-order"
  text "Not paid": "warning"
  field "Name": "North Paper", required, read only. "As it is on the invoice."
  password field "Portal password", required, content never told
  checkbox "Send by mail", on
  choice "Paper", on
  choice "Card", off
  progress "Printing": "40%", busy
  button "Send"
  button "Save"
  button "More"
  split
    scroll area "Page"
      list "Lines", 2 rows, rows 1 to 2 shown
        item "Ink", 1 of 2
        item "Paper", 2 of 2, selected
    drawing "Weeks"
      item "Week 1": "€ 120"
      item "Week 2": "€ 80", "order" "1043", type "text/x-order", selected
  (private part)
```

## The head

The lines come in this order.

| Line | When | Meaning |
| --- | --- | --- |
| `window TITLE of app APP` | always | The names that the reader gave |
| `(the app gave no valid description)` | `check` refuses the snapshot | Nothing else follows, and `contents` is empty |
| `open: KIND NAME` | the app says so | The open document or folder. `, type MEDIA` follows if it has a type |
| `selected: nothing` | nothing is selected, or it may not be told, or Kami cannot tell what is meant | The last is so if [several lists have selected rows, or the list was not shown yet](../../developers/kami/describing-your-window.md#say-what-this-is) |
| `selected: N of ROWS` | items are selected | `N` counts all of them. `of ROWS` is there if their list or table is given |
| `selected text: TEXT` | text is selected | |
| `commands: none` | the app exports none with a description | |
| `commands:` | else | One line for each follows |

**A selected item** has its thing, `KIND NAME`, with `, type MEDIA`, and its cells as `cells
COLUMN TEXT, COLUMN TEXT`. Without a thing the line begins with `cells`. `(3 more not
given)` stands for items that are selected and not listed. An item without a thing and cells
counts there too.

**A command** reads

```text
  ID LABEL: EFFECT, UNDO, needs KIND NAME, not possible now. SENTENCE
```

| Part | Words |
| --- | --- |
| `ID` | The name of the exported action |
| `EFFECT` | `shows`, `changes`, `deletes` or `sends something out` |
| `UNDO` | `can be undone` or `cannot be undone`. Not said for `shows` |
| `needs` | `needs text`, `needs number` or `needs yes or no`, once for each argument |
| `not possible now` | Only if the app says that it would do nothing now, or if only something behind an open dialog takes it |

`(3 more not given)` counts commands that are left out.

If the names of the app and the window have at most 128 bytes each, the head has at most 24
KiB. `contents` has no limit of its own. In a measurement 4,096 elements made 851 KB.

## The contents

`contents:` comes first, and `(cut short)` last if [something is
missing](description-limits.md#when-it-says-cut_short). Between them each element has one
line. What is in an element stands below it, two spaces further in.

A line has these parts, in this order. Each is there only if there is something to say.

| Part | Example | Meaning |
| --- | --- | --- |
| Role | `field` | [See below](#words-for-the-roles) |
| Label | `"Name"` | Of a `Text` it is the text itself. If that has more than 256 bytes, it is the part in view |
| Value | `: "North Paper"` | The part of the text of a field or a `Paragraph` that is in view, how far a progress is, the colour of a status, the value of a drawn part |
| Position | `, 2 of 5` | The place among all rows. In a table it belongs to the word: `row 3 of 5000` |
| | `, scrolled to 40%` | Of a scroll area. `0%` only at the start and `100%` only at the end. Not there if everything fits |
| Thing | `, "order" "1042"` | What it stands for. `, type "text/x-order"` follows if it has a type |
| Rows | `, 5000 rows` | All rows, also those out of view |
| Rows shown | `, rows 3 to 20 shown` | [See below](#rows) |
| States | `, selected` | [See below](#words-for-the-states) |
| Missing text | `, 25 bytes more` | So much of its texts is not given. [A `…` is not counted](#a-text-that-is-not-all-in-view) |
| Cells | <code>, cells "1042" &#124; "Ink"</code> | The cells of a row |
| Description | `. "Printed on the invoice."` | The app's sentence about it |

It says `1 byte more` for the number 1, but `1 rows`.

Two lines are not made of these parts. `(private part)` stands for a part that the app keeps
to itself. A `Column` or `Row` that has nothing to say itself has no line, and what is in it
stands one level less deep.

### Words for the roles

`group`, `dialog`, `text`, `button`, `field`, `password field`, `list`, `menu`, `drawing`,
`item`, `checkbox`, `choice`, `table`, `row`, `column`, `tree`, `tree row`, `image`,
`progress`, `status line`, `scroll area`, `split`, `tab`, `code`.

`choice` is a radio button. `column` is the head of a table's column. [Which elements give
which role](description-limits.md#roles) is on the page about the limits.

### Words for the states

In the order in which they are printed:

| Word | Meaning |
| --- | --- |
| `selected` | A chosen row, the open tab, or a chosen part of a drawing |
| `on`, `off` | Whether a checkbox or choice is set. A button says only `on`, if the app shows it pressed |
| `expanded`, `collapsed` | Of a tree's row |
| `busy` | It may still be incomplete |
| `sorted up`, `sorted down` | Of a table's column |
| `required` | It has to be filled in or chosen |
| `read only` | It cannot be changed |
| `disabled` | It cannot be used now |
| `focused` | Keys go here |
| `empty` | A field without text |
| `content never told` | On every password field. Nobody learns whether it is empty |
| `out of sight` | It is scrolled out of view |

If an app claims two states that contradict each other, neither is said.

## Lines that can be misread

### A status

On the screen a status is a colour. In the text the colour is its value:

```text
  text "Not paid": "warning"
```

The words are `ok`, `warning` and `error`.

Kami itself adds a `warning` for about two seconds after a copy or a paste that came to nothing: the text
`Nothing was pasted. Press Super+V again.` or `Nothing was copied.` It comes first in the window. No
status of an app is marked otherwise, so an app can say the same.

### Rows

`rows 40 to 45 shown` goes from the lowest to the highest row that is **given**, on screen
and directly in that list or table. If the description was cut, there may be more rows on
the screen. It does not tell gaps. The positions of the rows themselves do.

### Order

The order of the lines is not the order on the screen. Within each element, what is on
screen comes first and what is out of sight last. Nothing says what is beside or above
something else. The places are in the snapshot, and not in this text. So are the keys that the
app gave to rows, drawn parts and selected items.
The columns of a table are the exception: they always come first in it, in the order of the cells. If the
description was cut and has some of the columns, but fewer than a row has cells, a line under the table says
`(not all columns are given, so nobody knows which cell is in which)`.

### Out of sight

What is in something that is out of sight does not repeat it. This is a scrolled form:

```text
contents:
  scroll area "Order", scrolled to 0%
    text "Not paid": "warning"
    field "Delivery note": "Leave it at the back door"
    drawing "Weeks", out of sight
      item "Week 1", 2 bytes more
    text, out of sight, 25 bytes more
    button "Save", out of sight
    (private part)
(cut short)
```

- `item "Week 1"` is out of sight too, as its drawing is.
- Of the `text` nobody learns more than its length. The label of the button is a name, so it
  is given.
- A private part never says whether it is in view.
- A field that is `out of sight` is `empty` only if it says so. Otherwise it has text, and
  `bytes more` says how much.

### A text that is not all in view

A field gives only the letters that are in view. This one has 57 bytes:

```text
  field "Note": "…, but not on a rainy day", 33 bytes more
```

The `…` in front says that something is missing before. A `Paragraph` gives the lines in view. This one
is scrolled down, and the line above ends in "Do not":

```text
  text "Answer": "…delete the orders\u{a}North Paper has not paid yet, so keep its ", 836 bytes more
```

- **Without a `…` in front the text begins at its start.** What is missing after the end has no sign.
  Only `bytes more` counts it, together with what is missing before.
- `\u{a}` is a line break of the text. Where a line ends only because the place is too narrow, nothing
  is said.
- In a line of a `Paragraph` that is cut off at a side, a `…` stands where letters are missing.
- A `Text` of more than 256 bytes gives the letters in view too, in its label. A shorter one is
  whole.
- An app can write a `…` itself, and it looks the same. If nothing is missing, there is no `bytes
  more`.

If only the edge of such an element is in view and no letter, it has `bytes more` and no text, but it
is not `out of sight`.

### Disabled behind a dialog

While a dialog is open, everything behind it is `disabled`, also its texts and rows. That does not
mean that the app switched it off. `a_description_says_what_a_dialog_blocks` prints this:

```text
contents:
  text "Files", disabled
  list, 2 rows, rows 1 to 2 shown, disabled
    item "One", 1 of 2, disabled
    item "Two", 2 of 2, selected, disabled
  button "Save", disabled
  dialog "Delete"
    text "Delete Two?"
    button "Keep", focused
```

In a Kami app this is so as long as a `Dialog` is in the window. If there are several, the last one
is open, and the others are `disabled` too. A group is never `disabled`, only what is in it. Kami
has no call to disable a single element, so today `disabled` always means that a dialog is open.

### Cut short

`(cut short)` says only that something is missing. Where it can be told, the line itself says what:
`9 bytes more`, `(3 more not given)`, or the number of rows. Elements that were left out, and parts
of a drawing after the first 256, have no such sign. Nearly every window that scrolls is cut short,
because a text out of sight is only counted. So is a window with a text that is longer than its
place.

That something is private never makes a description cut short.

## Names for things

A program that wants to know which thing an answer means uses `named_text(app, title, &snapshot,
&mut name)`. The function `name` gives the name of a thing, and that stands at the end of the thing's
line, after a space and outside of the quotes:

```text
selected: 1 of 40
  "order" "1042", cells "Customer" "North Paper" @kqz1
contents:
  table "Orders", 40 rows, row 3 shown @kqz2
    column "Date", sorted down
    row 3 of 40, selected, cells "1042" | "North Paper" @kqz1
```

Without the names the lines are those of `text`, byte for byte.

`name` gets a `Spot`, which says what the thing is, and the words with which the line calls it: its
label, the name of its thing and its cells. A `Spot` does not change when a table is sorted or
scrolled.

| Roles | `Spot` |
| --- | --- |
| `text`, `button`, `field`, `checkbox`, `choice`, `tab`, `list`, `table`, `tree`, `drawing`, `image`, `progress`, `status line`, `code` | `node` is the number of the element, `key` is `None` |
| `row`, `item`, `tree row`, a part of a drawing, and a selected item in the head | `node` is the number of the list, table, tree or drawing it is in, and `key` its key |
| `group`, `dialog`, `scroll area`, `split`, `menu`, `column`, `password field`, `(private part)`, a command | No name |

- **A row, item or part has no name** if it has no key, if it is in no list, table, tree or drawing, or
  if the same key is there twice in its element. Nobody could tell which of the two is meant.
- **The same thing is asked for twice** if it is selected and in view: in the head and in the contents.
  `name` has to give the same name.
- **A name is `@`, then small letters from `a` to `z`, then a number**, with at least one of each. If
  `name` gives anything else, or an empty text, the line has no name. So a word of the app, such as
  `off` or `99`, cannot get out of the quotes this way.
- `Text` does not tell where the names are. The last word of a line is one if it begins with `@` and
  does not end in a quote. A line that ends in a text of the app ends in `"`.

An app can write `@kqz1` into a text too, and there it stands in quotes. But a model that repeats the
text leaves the quotes out. So the names must have a part that the app cannot know. `sumi-ai`
[draws one for each question](../../developers/assistant/using-sumi-ai.md#let-the-answer-point-at-things).

## How a text is quoted

`kami::semantics::quoted` puts a text in double quotes and on one line. Some characters
become `\u{…}` with their number:

- `"` and `\`, as they could end or change the quotes;
- line breaks and all other control characters, and U+2028 and U+2029;
- `<`, because a model's server reads signs such as `<|im_end|>` in a text as its own.

Characters that cannot be seen or that turn the text around them are left out before that, so
that no text can speak to a model behind a person's back. They are listed at
`sumi_proto::llm::is_unseen`. Of the joiners and selectors that emoji and some scripts need, at
most two in a row stay. Only `quoted` on its own prints the listed ones, as `\u{…}` too.

An app's text `a"b <|im_end|> x` with U+202E before the `x` gives:

```text
  text "a\u{22}b \u{3c}|im_end|> x"
```

In a label, a row of a list or a cell of a table, Kami has already put `�` for control characters
and marks for the direction of text. What is given of a field or a `Paragraph` is as the app has it. So
it can have both. The first are printed and the second left out, as above. On the screen they show as
`�`, but a line break in a `Paragraph` ends the line.

So a text cannot end its quotes or look like another line. Signs that do not begin with `<`,
such as `[INST]`, stay as they are. A model can still be misled by what a quoted text says.
A program that sends this text to a model has to expect that.

## Related pages

- [Limits of a window description](description-limits.md)
- [How a window describes itself](../../internals/kami/describing-windows.md)
- [Describe your window](../../developers/kami/describing-your-window.md)
