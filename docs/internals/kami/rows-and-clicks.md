---
title: "Rows: which are read, which stay, and which one a click is for"
description: How a list or a table keeps its place while its rows change, how a table of 50,000 rows reads only a few, which row a click chooses, and what quick clicks and keys are for.
audience: internals
subsystem: kami
topic: rows-and-clicks
status: current
verified_at: "3066bec45927e33dc5da187db9a98cf1bce7c7c1"
order: 15
sources:
  - user-std/sumi-ui/src/pictures.rs
  - user-std/sumi-ui/src/chips.rs
  - user-std/sumi-ui/src/selecting.rs
  - user-std/sumi-ui/src/table.rs
  - user-std/sumi-ui/src/paint.rs
  - user-std/sumi-ui/src/scrollbar.rs
  - user-std/sumi-ui/src/layout.rs
  - user-std/sumi-ui/src/edit.rs
  - user-std/sumi-ui/src/lib.rs
  - user-std/sumi-ui/src/tests/chips.rs
  - user-std/sumi-ui/src/tests/pictures.rs
  - user-std/sumi-ui/src/tests/presses.rs
  - user-std/sumi-ui/src/tests/table.rs
  - user-std/sumi-ui/src/tests/scrolling.rs
  - user-std/sumi-ui/src/tests/selecting.rs
  - user-std/kami/src/lib.rs
  - user-std/kami/src/chips.rs
  - user-std/kami/src/menu.rs
  - user-std/kami/src/secrets.rs
  - user-std/kami/src/seen.rs
  - user-std/kami/src/state.rs
  - user-std/kami/src/tables.rs
  - user-std/kami/src/view.rs
  - user-std/kami/src/runtime.rs
  - user-std/kami/src/runtime/auxiliary.rs
  - user-std/kami/src/runtime/batches.rs
  - user-std/kami/src/runtime/chips.rs
  - user-std/kami/src/runtime/batches/clicks.rs
  - user-std/kami/src/runtime/batches/dialogs.rs
  - user-std/kami/src/runtime/batches/linked.rs
  - user-std/kami/src/runtime/batches/shown.rs
  - user-std/kami/src/runtime/batches/tables.rs
  - user-std/kami/src/runtime/clipboard.rs
  - user-std/kami/src/runtime/clipboard/tests.rs
  - user-std/kami/src/runtime/clipboard/tests/cuts.rs
  - user-std/kami/src/runtime/clipboard/tests/lost.rs
  - user-std/kami/src/runtime/clipboard/tests/strip.rs
  - user-std/kami/src/runtime/clipboard/tests/typing.rs
  - user-std/kami/src/runtime/clipboard/tests/views.rs
  - user-std/kami/src/runtime/clipboard/tests/views/exporting.rs
  - user-std/kami/src/runtime/exporting.rs
  - user-std/kami/src/runtime/views.rs
  - user-std/kami/src/runtime/drag.rs
  - user-std/kami/src/runtime/draw.rs
  - user-std/kami/src/runtime/lost.rs
  - user-std/kami/src/runtime/strip.rs
  - user-std/kami/src/runtime/strip/tests.rs
  - user-std/kami/src/runtime/pointer_input.rs
  - user-std/kami/src/runtime/selecting.rs
  - user-std/kami/tests/rows.rs
  - user-std/kami/tests/tables.rs
  - user-std/kami/tests/views.rs
  - user-std/kami/examples/keypress.rs
  - user-std/sumi-window/src/hold.rs
  - user-std/sumi-window/src/strip.rs
  - user-std/windowd/src/keyboard.rs
  - crates/sumi-proto/src/window.rs
---

# Rows: which are read, which stay, and which one a click is for

A window shows the files of a folder. Somebody moves the pointer to the third one, to delete it.
At that moment a download ends, and three new files come in above it. The person sees the third
file, presses, and lets go. Which file is selected now?

If the window simply looks up what is at that point, it can be a file that nobody has seen
there. This chapter explains how Kami avoids that. It also explains what makes the rows stay
where they are, how a table can have 50,000 of them and read only a few, and what happens to
several clicks and keys that come before the next picture.

**Prerequisites.** You should know [how a window is laid out](layout-and-measuring.md): an
app gives a whole new tree after each change, and a layout gives each element its place.

**After reading this chapter you should be able to:**

- say which row a click is for while the rows change, and when it is for none;
- say what a dropped picture means for a click;
- say what a quick second click or key is for, and what a handler knows by then;
- say how an app lets a press count only for what was on the screen, and how it hears that the focus came
  by itself;
- say what becomes of keys and clicks that come right after a copy, a cut or a paste;
- say where a list and a table are after their rows changed;
- say which rows a table reads, and when;
- say what is still selected after rows went;
- find the code and the tests that hold invariants D7l, D7r and D7s.

## The problem: the tree is ahead of the screen

A program does not draw on the screen. It paints a picture into memory and sends it. The
desktop shows it a little later, or not at all if the window is covered. So at any moment there
can be three states of the same rows:

1. what the app has now, and the tree with it;
2. what is in a picture that is on its way;
3. what the person sees.

A click belongs to the third. But the places of the elements, by which a click is looked up,
belong to the first. This matters most for rows. They move often, and what a person does next,
such as deleting, is for the selected one.

## The model: remember what was shown

The answer has two parts.

- **Rows have names.** Each has an id, or in a table a key, that stays as long as it stands for
  the same thing. A place says where to look, and an id says what was meant.
- **Pictures are remembered.** With each picture the tree keeps which rows could be seen in
  it, and where. It learns when a picture came on screen. So it can say which id was at a
  point in the picture that the person saw. Then it looks for that id among the rows of now.

A row can be gone by then. Then the click is for nothing. That is better than a guess.

## Sumi's design

A list is `Kind::List`, or `Kind::Menu`, and Kami's `FileTree` is one. A table is `Kind::Table`
of `sumi-ui`, and Kami's `Table` is one. What a press or a key does in it is in `tables.rs` of Kami.

### The pictures

`Pictures` (`pictures.rs`) holds up to three of them. Each has a map from a list or table to its
visible rows, with the part of each row that could be seen. It also holds which lists and tables a
person has seen by then, for [what "this" is](describing-windows.md#the-subject), the lines in view of
each [text that can be selected](#text-that-a-person-selects), the version of each element that has one,
and which elements were whole in view, for [presses that wait for
that](#a-press-only-for-what-was-seen).

| Field | Which picture | Set by |
| --- | --- | --- |
| `painted` | The one painted last. After a refusal it is the one in `sent`, or none | `Tree::paint`, `picture_refused` |
| `sent` | The one on its way | `picture_sent` |
| `shown` | The one on screen | `picture_ended` |

`row_at` looks at `shown`. In a window that was never told of a picture, as in a test, the one
painted last counts. Before the first one it is the layout.

It gives nothing:

- if no row of this list was at that point in the picture;
- if the row is gone;
- while a layout is due, as nothing has a place then.

A new tree takes over the pictures of the old one (`retain_controls`), and so the ids go on
to mean the same.

Kami tells the tree of its pictures in two places:

- `draw` in `runtime/draw.rs` calls `picture_sent` when the desktop took a picture. One that it
  refused, as for lack of memory, was not seen by anybody and does not count. For that it calls
  `picture_refused`.
- `picture` in `runtime/auxiliary.rs` turns the desktop's `FrameDone` and `Discarded` into
  `picture_ended`. The run loop in `runtime.rs` calls it for the main window, and `Surface`
  for the others. These events come in order with the input. So a press that came before
  `FrameDone` is still for the picture before.

For the right button Kami asks `row_at` itself, in `Scene::hold` (`seen.rs`).

### A dropped picture

`Discarded` says that the desktop dropped a picture. It can still have been on screen: the
desktop also drops one that it took over just before, as when the window gets another size.
This always happens to the first picture of a window that opens while a sheet is open: the window
gets its smaller size in the same turn. `FrameDone` then comes with the next picture, so a program
must not wait for it without drawing again.
The message does not say which it was. So `shown` becomes what the dropped picture and the one
before have in common: the places where both show the same row. Everywhere else a click is for
nothing, until the next picture is shown.

If the very first picture is dropped, there is none before it, and it counts itself for clicks. For
"this" it adds nothing.

### Text that a person selects

In a `Paragraph` a press is for a letter, and the text can grow or change before the next picture. So a
picture also keeps the lines that could be seen of it (`Shown::texts`): where each stands, which bytes of
the text it shows, and what these were (`SeenLine` in `selecting.rs`). `text_at` finds the letter at the
point in that picture. If the text of now has the same bytes there, the press counts for them. If not, it
selects nothing. After a dropped picture only the lines count that it and the one before show at the same
place (`same_texts`).

A selection is two places in the text, and stays as long as the bytes up to its later end are the same
(`Selected::follow`). So more text behind it leaves it, and any other text ends it.

At the end of a line within a word there is nothing between the two lines, so the end of the one and the
start of the next are the same place. `Selected::at_end` tells on which of the two the keys go on.
Otherwise **Shift** and **End** would go one line further with each press.

**If the text with the focus goes,** or all of its letters, the keys go to the area around it if that still
has its bar. Otherwise they go to what had the focus before the text (`Tree::before_text`): the last thing
that is no `Paragraph`, also a button. Only if the person types for a password, Kami gives the focus to
that. `Tree::focus` notes that, as every way to a text goes through it: a click, the menu of the right
button, **Tab** and the app. If only the click did, Return could press a button that the person has left
since.

Whether the area still has a bar shows only at the next layout. So `Tree::retain_controls` gives it the
focus by its old bar, and `Tree::layout` passes the focus on if the bar is gone, then or later. It does not
if the person has gone to the area since, as `Tree::focus` forgets `before_text` then. `Scene::behind`
keeps all three places for a dialog (`Tree::keys`), so the text can also go behind it.

### A press and its release

They are two events, and new rows or a new picture can come between them.

**In a list with the left button** the press remembers the row and its place (`press_of`).
The release chooses that row if it still exists and the pointer is still on the list, and
there at the old place or on the row where it is now (`release_row`). If not, no row is chosen,
and keys go on from the one before.

**With the right button** Kami remembers the row at the press. At the release the menu opens for
it, if the row still exists, the pointer is still on the list, and it moved no more than 4
pixels. The app can change the rows, or what is selected, in answer to that click. So the menu opens
only if the row is there and selected after that too (`Scene::has_item`). Otherwise a command for all
that is selected would be for another row than the menu.

**In a table with the left button** the press selects the row at once (`Scene::press_row`). So a
new picture before the release changes nothing. There is one exception: without **Shift** or
**Ctrl** a press on one of several selected rows leaves them all, as a person may want to drag
them. The release then makes it the only one, if that row still exists and the pointer never was
more than 4 pixels away.

**On a button, a checkbox, a radio button, a tab or the name of a column** the click acts at the
release, and once. A button for a command or with a menu is one of these too. The window can change
in between as often as it likes, such as with each piece of an answer that streams in. If the
size of the window changes and nothing else does, that [calls the click off](#failure). Otherwise the
release acts if all of this is so (`Scene::holds`, `Scene::ends`):

- **It is the same element**, by the rule of `Element::is` [below](#several-inputs-before-the-next-picture),
  and it can be used: it is shown, not disabled, and no dialog is in front of it.
- **Nobody else has turned it on or off.** A click turns a checkbox over. If the app or a key did
  that during the press, the box is already as the person wanted it, and a click would undo it. The
  same goes for a button that the app shows pressed, also one for a command, and for the name of a
  column: if the rows go up, down or not at all by this column since the press, the click does
  nothing. Kami knows that only from `.sorted(...)`. A table that has only `.on_sort(...)` keeps its
  order to itself, and a click counts. A radio button and a tab always mean "this one", and a button
  with a menu only opens that, so for them it does not matter.
- **For a command or a menu, the focus is where it was** at the press. A command is for what has
  the focus. If the person or the app has moved that, the command would be for something else, so
  the press is over.
- **The pointer is on it**, wherever it is now. Or the pointer is still where the element was at the
  press, some of the element is in view, and nothing else that can be pressed has come there. A
  disabled button and a scroll bar count as something else, a text does not (`Tree::ends_click`).
  For the name of a column, some of that name has to be in view. A row of the table is not enough
  (`Tree::name_place`).

A column goes by its key, like a row, and the rows have to be sortable by it both times. So hiding
the column beside it, or moving it, does not make the press one for another column.

What this compares with is the window in which the press had its turn. So two quick clicks on a
checkbox turn it over twice, also in one batch.

What is pressed looks pressed until then, also in a new window (`Press`, `Tree::holds`). Once it is
another element, disabled, behind a dialog or turned over, the press is over. It does not come back
if the element, the column or the order does (`Scene::end_lost_click`). The press also ends if the window is hidden or loses
the focus, if the person presses another button of the mouse, and at a press after a release that
never came. On a button or a choice it ends too if the person moves the focus by a key. If the app
moves the focus, it goes on, but not for a command or a menu.

**The key decides what the same button is.** With a key the name may change, so "Stop (3 s)" can
count down under the pointer. But a "Stop" that becomes "Delete" under the same key acts too, and
deletes. A button that gets another meaning has to get [another
key](../../developers/kami/clicks-and-keys.md#give-each-row-a-key).

**All that can be pressed**, with the first button of the mouse if nothing else is said:

| What | It acts | It does nothing if |
| --- | --- | --- |
| Button, checkbox | At the release | It is another one, disabled, behind a dialog or turned over by then, or the pointer is on something else |
| Radio button, tab | At the release | The same, but it acts also if it was turned over |
| Button for a command (`Button::command`) | At the release | The same as for a button, or the focus has moved |
| Button with a menu (`Button::menu`) | Opens the menu at the release, below where the button is then | The same as for a command, but it does not matter whether the app shows it pressed |
| Name of a column | At the release | The same as for a button. The order by this column is what can be turned over |
| Name in a menu bar (`MenuBar::item`) | Opens the menu at the release | It is another one, the focus has moved, or the pointer is not on it. Where it was does not count |
| Row of an open menu | At the release | The pointer is not on the row that was pressed. A new window closes the menu |
| Row of a list | At the release | The row is gone, or the pointer has left the list, or it is neither on the row nor where that was |
| Row of a table | At the press. One of several selected rows becomes the only one at the release | The row is gone. At the release also if the pointer was more than 4 pixels away, or is not on the table |
| Label in a field (`Chip`), its `×` | At the release. The press gives the label the focus, and the release on the `×` gives it to the field. The second press of a double click on a `×` does nothing, whatever is there by then, such as the next label (`Scene::is_double_click`) | The same as for a button |
| Field | At the press: the focus and the caret | It is another one, or behind a dialog |
| `Paragraph` | At the press: the focus, and where a selection starts. It follows the pointer | It is another one, or behind a dialog. If there are other letters by now, it gets the focus and selects nothing. With `.on_point(...)` the app gets the press |
| Drawing with `.on_point(...)` | At the press | The same |
| Text to drag out of a drawing (`.on_text_drag(...)`) | The drag begins at the press | A scroll bar or a divider is there, a menu is open or a modifier key is held. It ends if the focus moves |
| Scroll bar, divider | At the press, and it follows the pointer | It is another one, or not at that point any more |
| Anything with a menu, by the right button | At the release | It or the row is gone, or the pointer has left it or was more than 4 pixels away |

A `Text`, a picture and a progress bar take no press. Only a scroll area around them gets the focus.

Which row or column it is, `Tree::table_at` says. It uses `row_at`, so it names the row on screen.
For a name it goes by the layout. Kami asks it before it does anything with the press
(`Scene::look`). Nothing in `sumi-ui` holds that order, so whoever shows a table without Kami has
to keep it. A press on a scroll bar can move the rows, and after that `table_at` gives nothing
until the next layout.

### Several inputs before the next picture

Keys and clicks come in *batches*. Kami brings the window up to date before each batch. But an
input in it can change the state again, and the next one follows at once, with no picture in
between. The rule for this is: **fast input does the same as slow input.** Two steps make it so.

1. **Look.** Before the first input of a batch, `Scene::look` notes what is at the point of each
   press and release of a button: the element, the place in it, whether a scroll bar or a divider
   is there, the row or the column of a table, and the row of an open menu. This is a small note
   and not a copy of the window.
2. **Renew.** Before each input, `Scene::renew` makes the window that is due. The input works on
   that one. So a handler, a command and a menu are always those of the newest window, and have
   what the input before left. A press goes to the element of the note, wherever it is by now.
   If that is gone, or behind a dialog that has opened since, nothing happens (`Scene::there`).

Some handlers of the app run in the middle of an input, and Kami still has something to do after
them. If one changed a state, the window is made again there too:

- after `on_key`, if it leaves the key to Kami. The key is for the rows that are left then. If the
  element is gone, behind a dialog or without the focus, the key does nothing more, except as a
  shortcut with **Ctrl**;
- after `on_point` at a press on a row of a table, before that row is selected;
- after `on_context_point`, before the menu opens.

The wheel moves what is under the pointer by then. Keys have no point. They are for what has the
focus when it is their turn, also if that has only just come.

**Which element is still the same one** (`Element::is`):

| Element | It is the same if |
| --- | --- |
| Any | It has the same id: the same parent, the same kind, and the same key or, without one, the same place among the children. With `key_in_window` the parent does not count |
| One without a key | Its label is the same too |
| A button for a command (`Button::command`) | It stands for the same command, also if it has a key |
| A checkbox, a radio button, a tab, a list, a table or a split | It is bound to the same state, also if it has a key |

So without a key, a button that took the place of another one with the same label passes for it.
What its handler does Kami cannot compare, nor for what `.pressed(...)` stands. An app that makes new
states at each change of the window loses the clicks during which that happens.
An app that shows a "Delete" for each order [gives each row a
key](../../developers/kami/clicks-and-keys.md#give-each-row-a-key).

**Typing in a field is the exception.** Each letter changes a state, and a window for each would
be much work. The field has the letters already, so more typing goes on without a new window:
letters, **Backspace**, **Delete** and the keys that move the caret. If the field has a handler of
the app for the input, it gets the newest window all the same. This has a price: if the app opens
another field or a dialog in the middle of the typing, letters that come in the same batch still go
to the first field.

**From one batch to the next** this does not help. The note says what is at the point in the
newest layout, and its picture may still be on the way. For a row, the pictures correct that. For
a button nothing does, unless the app asks for it: a press is for what is at that point by now. Mostly
this lasts for one picture. If there is no memory for a picture, it lasts until there is.

### A press only for what was seen

Where a press sends or deletes what the window shows, the newest window is the wrong one to go by. So an
app can let Return, Space and a click on an element count only for the picture that the person saw.
There are three conditions, and `seen.rs` asks for all of them:

| The app says | What is compared | Asked by |
| --- | --- | --- |
| `only_as_shown(version)` | The version in the picture on the screen (`Tree::saw`) with the one of now | `Scene::as_shown` |
| `only_with_in_view(keys)` | Whether each of these elements was whole in that picture: its place was not cut, and of a label at least one letter showed (`Tree::saw_whole`) | `Scene::saw_all` |
| `only_after_seeing(key, time)` | How long that element has been whole in view with the version of now (`Scene::since`) | `Scene::saw_long` |

**For a key** `Scene::key_as_shown` asks at its turn, before `on_key`. If it says no, the key is over. If
`on_key` is that of an area around the text with the focus, the area is asked too
(`Scene::element_as_shown`).
**For a click** the press notes the version that was seen, and whether the other two conditions were met
(`Down`). At the release the version of now must be that one, and all must still be in view
(`Scene::holds`). The time counts at the press only.

**The pictures are the same as for rows.** So a dropped picture is treated alike: what counts is what it
and the one before share, both for versions and for what was whole. If the first picture of all is
dropped, nobody has seen a version. Input that waited for the clipboard goes by the picture of its
moment.

**The time** is in `Scene::since`: for each element with a version, which one was on the screen, and
since when. `Scene::seen_at` renews it after each picture, and `picture_ended` in `runtime/lost.rs`
calls that. An element that keeps its version keeps its time. One that has gone out of view, or gets
another id, loses it. It is enough that a part of the element was in view. The beginning is when Kami
hears of the picture, so late rather than early, and the end is the time of the press in the input. So a
busy app makes the wait longer and never shorter. In a scene without a desktop `Scene::set_time` says
the time.

**The focus can come by itself.** The person presses Return for "Stop", but "Stop" has gone and the
focus is on "Send". The three conditions do not catch that, as "Send" may have been on the screen for a
minute. So Kami tells the element (`on_unasked_focus`), and the app decides. It is told at three places:

- **`Scene::update`** compares who has the focus before and after. Whatever moves it in there is not the
  person. A menu that closes in there, or in `Scene::cancel`, counts too, as it had the keys.
- **`Scene::focus_unseen`**, after **Tab** or a press of the mouse button that moved the focus: if the
  picture did not show the element with its version yet, the person wanted to get to something else.
- **`Scene::menu_key`**, if the menu cannot go on because the window has changed.

The handler gets the key of what had the focus before, and whether that went away by the person's own
click (`Unasked`). For the second, `Scene::button` notes whether the click has changed a state, and the
next update takes the note. If the handler changes a state, the update begins anew, so that the next key
finds the window with that. An app whose handler always changes something is stopped after 8 times
(`a_handler_that_always_changes_the_window_does_not_hold_it_up`).

**What it does not cover:** `on_point`, the rows of a list or a table, commands by a shortcut or a menu, and
what another window hides.

### An open dialog

As long as a `Dialog` is in the window, all input is for what is in it. `Controls::add` notes the
last one in the window. `Scene::open_dialog` gives it to `Tree::modal` in each update, before the
layout. `Tree::active` then says of everything outside it that input cannot reach it. The rest goes
by that:

- **Clicks.** `Scene::there` asks `active`, at the press and at the release. So a press in the batch
  that opens the dialog counts for nothing, for both buttons, also if the dialog is gone again at
  the release. The wheel and `Tree::hit` start at the dialog and not at the root.
- **Keys.** Nothing outside can have the focus, and **Tab** stays inside (`Tree::traverse`).
- **Commands** go up from the focus and stop at the dialog. If nothing in it takes the focus,
  `Scene::invoke` starts at the dialog itself.
- **Dropped text** is for the root view, and that is behind (`Target::current` in
  `runtime/drag.rs`).
- **The focus** that a dialog took is kept in `Scene::behind`, one entry for each dialog that had
  the input. Two that open in the same update get one entry, for the last. When some of them are
  gone, the focus goes back to what had it before the first of these. If that was a text that is gone,
  it goes [where the keys go then](#text-that-a-person-selects).
- **Files.** `Scene::takes_document` makes the window that is due and says no if that has a dialog.
  The run loop asks it for the main window before it opens the picker for Super+O. A picked file and
  one that the desktop brings both go through `Clipboard::document`. That first lets go on [what
  waits](#input-that-waits-for-the-clipboard), which can open a dialog itself. Then
  `Scene::hand_over` asks, and reads the file only after a yes. After a no a picked file is dropped
  without a message. The file that the app was started to open comes before the first update. No
  dialog is known then, so it is taken. Only if a call of an exported action comes before it, the
  window is made first, and the file is one like any other.

Super+S, closing the window and calls of exported actions do not ask.

### Input that waits for the clipboard

A person pastes with Super+V and presses **Return** to send the form. The clipboard belongs to the
desktop, and the text comes a moment later. The Return must not overtake it. So in the main window
everything goes through one queue, in the order in which it came (`Clipboard` in
`runtime/clipboard.rs`, with `Hold` of `sumi-window`, which the terminal uses too). There are three
kinds of things in it (`Turn`): a batch of input, the proof of a press, and the wish to close the
window. The proof comes from the desktop right after the press. The app has to show it, once, to ask
for the clipboard. After a copy, a cut or a paste nothing leaves the queue until the desktop has
answered or the wait is over.

**Another window of the app needs such a proof too** (`Views` in `runtime/views.rs`). A button acts
at the press of a key, but at the release of the mouse. So with a key the app asks for the window in
the turn before that of the proof, and with a click in a later one. A request therefore stays until
the proof of its press is there. Only a request that is made during a turn of input counts. `Views`
drops any other, or a job that ends could open a window with a press that was for something else.
The desktop decides in the end (`Keyboard::issue` and `Keyboard::exchange` of `windowd`). Of the keys
it accepts only a plain Return, and Super+O if the document picker has not used its proof.

**A button that saves a file goes by the very same rule** (`ExportRequest` in `runtime/exporting.rs`). `Views` keeps
one thing that the last press has asked for: nothing, a window or a file (`Asked`). So a press can never have both,
and there is no second rule that could differ. If one turn asks for both, the window opens, as only the file has
somebody who hears that it was not saved. For a file the desktop accepts Super+S in the place of Super+O.

The app has to hear what became of each file. So `ExportRequest` is open only during a turn whose press can still
have something. At any other time while an app holds the request, `ask` keeps the answer, and the app hears a no at the start of the next turn of the
loop, which does not wait then. It could not hear it in `ask` itself: its handler can hold a borrow that `completed`
needs. The app holds the request in `Offers`. When the last holder goes away, it delivers pending refusals.
With no app left to do that, a later `ask` calls the callback immediately with `false`. A file that was taken
and is dropped later says no when its `Answer` goes away, whatever dropped it. A press can stay without a proof, for example if `windowd` handled
it more than 2 seconds late. `Views::deadline` wakes the loop then, so that the app does not wait for ever. A key that
repeats has no proof of its own. A request from it is refused, for a window as for a file.

`Saving` holds the one file that the desktop has not answered for, whether it came from a button or from Super+S.

A press that did nothing has a proof too, and the desktop would accept it. That is one behind a lost
paste (see `Scene::lost` below), one from before a dialog that opened while it waited, or one that came when
the app was ready to end. One that `Clipboard::leave` let go on at once is treated the same. So
`Clipboard` remembers such a press (`blind`), and gives `Left::Blind` when its proof comes. `Views` then
forgets the proof. Otherwise the release of a button that was pressed before the paste, or a turn of the
wheel, could open a window with it. `Turn::Lost` is no input: `Views` counts no request from it, and
forgets nothing.

An example, with an answer that takes 40 ms:

| Time | What comes | What Kami does |
| --- | --- | --- |
| 0 ms | Super+V and its proof | Asks for the text, and waits until 2000 ms at most |
| 15 ms | Return | Puts it in the queue, with a note of what is on the screen |
| 25 ms | Background work ends | Builds and draws the window anew. The field keeps its id |
| 40 ms | The text | Puts it in the field, then handles the Return. The form has the text |

**What the person saw is noted when the batch comes** (`Scene::look_at`, `Look`), as the window can
change several times before its turn. The note has the element at each press, the rows on the screen
(`Tree::on_screen`) and the highest id so far. `Scene::dispatch_seen` handles the batch with it. For
that time `Tree::look_at` lets clicks go by the rows of the note. Which lists count as seen, for a
description, stays as it is.

**A dialog that opens meanwhile** gets nothing of it. Ids only go up, so a dialog with a higher id
than the one in the note is newer than the batch (`Scene::asks_since`). Kami looks at this before
each press in the batch, on the newest window. So it also holds if a key that waited opens the
dialog itself, for all that comes after that key, and for letters. Releases still count, as they end
what was pressed before. A dialog that has the same id is the same one, whatever it asks. Without a
key its id goes by its place in the parent, so it is a new one if an element before it comes or
goes.

**The wait ends** when the desktop has answered, whichever way. It also ends 2 seconds after the
press that asked, as the proof of the press ends then, and with more than 64 keys and clicks or more
than 1024 events of any kind. Then the input goes on. A text that comes later is inserted only if
nobody has pressed a key or a button after the Super+V: each press gives up the request before it
when it has its turn (`Clipboard::turn`). A Return that waited is such a press.

**If the text does not come, a Return must not send the form without it.** So behind a lost paste a
press can only type (`Scene::only_types` in `runtime/lost.rs`). Letters go on, and Tab, the keys that
move or delete in a field, a click into a field, a copy, a cut and another paste. A `Drawing` that takes
text counts as a field here. All else does nothing. `Scene::lost` says how far "behind" goes:

| State | What it means | What is behind the paste |
| --- | --- | --- |
| `None` | No paste was lost | Nothing |
| `Due` | The paste is lost, and no picture was sent since. One that is on its way is older | Every press |
| `Sent` | A picture without the text was sent | Every press |
| `Shown(time)` | It came on the screen then | What was pressed up to 500 ms after that time (`LOOK_NS`) |

`Scene::paste_lost` starts this and puts up the strip, see below. So there is a picture also if nothing
else has changed, and the half second begins when the person can read what happened. If the desktop
drops the picture, the state is `Due` again.

**A held key goes the way of its press.** Many keyboards begin to repeat about 500 ms after the press, just
when that ends. So `Scene` keeps the keys whose press was left out (`out`), and leaves out their
repeats until the key is pressed anew or the window has a new focus. The keys that were pressed while the
app was ready to end are kept there too (`Scene::not_taken`), also if no paste was lost.

**A loss must be noticed when it happens.** If it were first noticed at the next press, the person would
press Return long after a paste that did nothing, and it would be left out as unseen. So
`Clipboard::deadline` wakes the loop when the wait for the text or for the proof ends. `Clipboard::next`
then gives `Turn::Lost`, which does nothing. But the loop makes a picture after each turn, and would go
to sleep without one otherwise.

**The strip says it.** It has two texts: "Nothing was pasted. Press Super+V again." and "Nothing was
copied.", the second also for a cut. What Kami shares with the terminal is in
`user-std/sumi-window/src/strip.rs`: which of the two is said, for how long, and which picture has it.
`Strip` has the states of the table above, so its time counts from the picture that first shows it.
`Scene::tick` takes it away 2 seconds after that (`TELL_NS`), and the loop wakes up for it (`wake_at`).
Every new loss begins this anew, with a picture of its own. **Keys do not take it away.** Somebody who
types on has not read it by that, and a reader could see in the description when a key was pressed.
`runtime/strip.rs` finds the place and paints it.

The strip is no element of the tree. An element would move others, the app could take it away in its
next window, and it would have to be left out of everything that looks for elements. It is painted last,
over all else (`Scene::paint_strip`). `Scene::lay_strip` tries four places in turn and takes the first
that covers neither the element with the focus, nor an open dialog, nor the open menu, nor what [a press
waits for](#a-press-only-for-what-was-seen): the whole text at the bottom edge, the whole text at the
top edge, and the same two for the first sentence alone. If none is free and a `Paragraph` has the focus,
it tries the four again without that one: a long text can fill the window, and is only read. Of all the
others the person must see each, as the next key is for one of them or agrees to it: a Return can press
"Discard". What a press waits for is each element with a version, and each that is named in
`only_with_in_view` or `only_after_seeing` (`Scene::taken`). Only what is in view of them counts. If none
is free then either, there is no strip. The 500 ms begin with the next picture all the same.

**A click on it** takes it away and finds no element below, as the person cannot see that
(`Scene::look_at`). What counts is the picture on the screen (`Strip::place`) and not what Kami says by
then. Otherwise the second click of a double click would press what is under the strip, and so would a
click just after its 2 seconds.

A copy is told as lost if the desktop refuses it, cannot be asked, or if the copy is given up while it
waits for the one before it. Two cases are not told. A copy that nobody answers may have worked. A cut
that came back too late has its text on the clipboard, so "Nothing was copied." would be wrong. A lost
copy does not replace what is said of a paste as long as that one holds keys back.

**Why a picture and not the moment of the loss?** Nothing else tells the person. On a slow machine a
picture can take most of a second, and a Return in that time was pressed without knowing. **Why 500 ms
more?** A picture must be looked at. A Return 100 ms after Super+V was pressed blind. If it is left
out, the person presses it again; if it goes on, a form is sent without its text. The terminal has the
same 500 ms, but counts them from the loss or from the last key that it left out: it leaves out the
letters too, and the end of a line must not become a command of its own. **Why the time of the
press?** A key that was pressed before the picture can come after it. The time in the input is of the
same clock.

A paste is lost in more ways than by an answer. `Clipboard` finds them all in four places: the wait for
the text or the proof ends (`next`), it asks and cannot (`ask`), the answer has no text (`receive`), or
something gives up the request (`cancel`). There are two more places, both in `Scene`:

- `Scene::dispatch`: a paste with another press or a repeat of another key behind it in its batch. The
  desktop gives a proof only for the last press. A repeat of the V itself counts too once Super is let
  go, as it types a letter then. In a window without a clipboard, so in all but the main one, every
  paste is lost there.
- `Scene::not_taken`: a paste that comes while the app is ready to end. No window takes it. That
  matters if the end is called off. `Clipboard::turn` calls this for the main window, and
  `Scene::take_input` for the others and for an app that no desktop started.

**A batch can close a menu and paste.** So `Scene::dispatch` looks for an open menu at the place of each
press, and tells `Clipboard` with `LastPress` whether the last one may ask the desktop. Before the batch
or after it would both be wrong.

**Some things do not wait.** `Clipboard::leave` lets everything go on at once, without the text and
without asking for more. The run loop calls it before the focus changes, when the window is hidden,
before another document comes and before the app is asked to quit. `Clipboard::session` does the
same when the session wants to end. It drops a wish to close that waited, as the app is asked about
the same window now, and a second question would stop the logout. If the app has already said that
it is ready to end, what waits is dropped.

**Whether the text still fits** is checked when it comes (`Responder::current`). The same element
has to have the focus, with no menu open and the same document. A field takes the text also in a
window that was built anew. Anything else, such as a drawing or a table, does not, as nothing says
what it shows now.

### The text of a key

This goes for all keys, not only for those that waited. `windowd` adds the text to a key when the
key comes, and only if the window has asked for text (`Keyboard::edits`). At that moment nobody
knows yet who will take the key: a **Tab** before it can lead to a field. If Kami asked only when a
field gets the focus, a letter right after the Tab could come before `windowd` knew of it, without
its text, and be lost. So each window asks once, before its first picture and whatever has the
focus, and never switches it off (`draw`). For that `windowd` takes this one wish also from a window
that does not have the input yet (`may_ask`). It still makes text only for the window that has it.

At its turn Kami looks who takes the text (`TextOwner`): a field or something else that takes text, or
an open menu. If nobody does, the key is handled as the plain key. So a Space that waited still
presses a button.

**On a text to read it is a field.** A click on a `Paragraph` takes the focus, and so does one on the
`Scroll` around it. Who has copied something there wants to type on, and the letter should not be lost. So
`Scene::field_to_type` looks for a field: the one that had the focus last (`Tree::last_typed`), or if that
is gone, the password for which they still type, or else the one with `autofocus`. From a label in a field
it is that field. A dialog can have fields too, and they had the focus last when it closes. So `Tree::keys`
keeps the one from before a dialog, and `Tree::give_back` brings it back. The focus goes there first
(`Scene::go_to_type`), and then the letter, the accent or the paste. If the app listens to the keys of the
text or of its area, it is asked before that (`Scene::text_uses`), as it always got these letters. A
`Responder` for a paste notes both: the field, and what had the focus at the request. If the focus is
elsewhere when the text comes, nobody gets it.

Return goes to the field too, but does nothing there. It could have been for the text. The next one is for
the field, and its handler decides.

**What is typed for a password comes nowhere else.** A new layout can move the letters from a password to a
field in which they can be read, and a Return to a button. `Hands` in `secrets.rs` keeps for which password
the person types. `Hands::before` looks at that before each layout and `Hands::after` after it, and
`Hands::chose` hears of a click and of Tab. `Hands::password` tells Kami where the focus goes if it has to
choose itself (`Controls::next_focus`). If the app asks for the focus, or the password is gone, the focus
goes elsewhere all the same. So `Scene::goes_nowhere` leaves keys out in `Scene::dispatch`, and
`Scene::strays` the letters in a scene without a desktop.

| Event | What happens |
| --- | --- |
| The person is in a password, or on a text from which the letters go to it | They type for that password |
| They click on something else that takes the focus, or go there with **Tab** | They have left the password, and all keys go on. A text or an area does not count, nor does a click that leaves the focus where it is, as on a menu bar or, mostly, with the second button |
| `on_key` of the password takes a **Return** | They have left it, until the next key or until they go into it again. The repeats of that Return do nothing |
| What had the focus is gone, or takes it no more, and the app asks for nothing. So an area loses its bar when its text gets shorter or the window larger, or a text goes | Kami gives the focus to the password if that is there and not behind a dialog. The letters go on there. The same goes for a letter on a text whose field is gone |
| The app asks for the focus: an element with `autofocus` is new, or its flag turns on. The password is still there | The keys go to the new element. The first key that comes 500 ms or more after the last one, and after a picture with the new focus, leaves the password for good |
| The password is gone | Keys go nowhere until none came for 2 s (`GONE_NS`), counted from the first picture without it, or until a click or **Tab** |
| A dialog opens over the password, or is in front again after another one | Keys go nowhere until the dialog was on the screen for 500 ms (`LOOK_NS`) and no key came for 500 ms, or until a click into it. **Tab** counts only after those 500 ms on the screen |
| The password goes while keys go nowhere in the dialog, or the dialog opens while they do as it is gone | The same, with 2 s in place of the 500 ms without a key and on the screen. **Tab** counts after 500 ms on the screen also then. If the dialog has a password that gets the letters, it is 500 ms for all |
| **Shift** or another modifier is pressed, or repeats | It is a key, so the time without one begins anew. But it ends nothing: the password is not left by it. If the time was over at its press, the next key counts, or nobody could begin with a capital letter |
| The app asks for the focus while keys go nowhere | The time begins anew, with the next picture |
| The dialog closes | If the password has the letters again, they go on there. If it is gone, or if the app had asked for the focus before, it is as in the row for that |
| Another password has the letters | Nobody can read them there, so they go on. But a dialog holds them back at first also then, as Return would send it |

"Keys go nowhere" is for all but a copy, a paste, which is told as one that brought nothing, and keys in an
open menu. A repeat never ends it: a keyboard begins to repeat about 500 ms after the press, which can have
been for the password. The times count from a picture, as with `Scene::lost` below, because the person
cannot know before.

**What this does not cover.** It goes by times, and nobody knows what a person thinks. Who types a password
with pauses of 2 s and more, and looks at the keys, types on into the field that has the focus after it.
With pauses of 500 ms and more a key can act in a dialog. By that they have left the password, so if the app
takes the dialog and the password away then, the next letters can be read. If the app asks for the focus all
keys go to the new element from the start. Only an app that keeps the password in the window until the
person has sent it prevents that.

**Space on a label in a field presses that label.** So there the text of the key counts as nobody's
(`Scene::presses_label`), although all other letters go to the field. `Scene::key` gives neither Space nor
Return on a label to `on_key` of the field, with any modifier: the field can wait for something that the
person has not seen, and on a label nobody has asked for that.

**An accent belongs to one element.** Alt+' and Alt+`` ` `` are *dead keys*: they show an accent, and
the next letter gets it. `windowd` puts the two together, but it knows windows and not fields. It
would also give the accent to a letter in the next field, or in a password, if the focus moved in
between by a shortcut or by the app. So Kami remembers who had the dead key (`Scene::own_edit`). It
compares that with who takes text after each layout (`Scene::keep_accent`), before the next key has its
turn. If it is somebody else, such as a menu that opened, the accent is nobody's, also if the focus comes
back. The next letter still arrives with it, and Kami takes it off (`unaccented`). The same goes after
the window was hidden or the person was asked about closing it, as the accent is not shown any more
then.

If `windowd` refuses the wish for text, such as for lack of memory, Kami asks again later. Letters
until then have no text, and a field takes nothing from them.

### After the click

The two buttons leave the list in different states (`Node::loose`).

- **Left button, or an arrow key:** the chosen row has to be in view. If it is not, the next
  layout moves the list until it is. So a click right after the wheel, before the scrolled
  picture is there, chooses the row that was visible, and the list goes back to it.
- **Right button:** the list stays where it is, so that the row does not move away from its
  menu. A right click right after the wheel is also for the row that was visible, but the list
  does *not* go back. So the menu can be for a row that is out of sight by then. After a turn
  by 30 rows, a right click on the third row chooses row 3, while rows 31 and on are shown.

A list that is left alone in this way stays so, also when the menu is closed. If the window
gets lower or rows come above, the chosen row can go out of view. It is the same after the
wheel. The next arrow key, or a click on a row with the left button, ends it.

In a list an arrow key goes on from the row that was chosen last, if it is still selected. If the
app has selected others since, it goes on from the first of these in the list. If none is
selected, it goes on from the one chosen last after all (`Tree::choose`).

**A table** keeps this row in `Picked::lead`, and the app can read and set it. Whatever sets the
lead brings its row into view. A right click on a row that is already selected does not set it, so
nothing moves and the keys go on from the old row. If the app sets another lead, the table shows
that one (`show_picked`). If the app only selects other rows beside it, the person stays where
they are.

A row at the very edge does not show whether there is another one behind it. So the row comes into view
as if the rows above and below it belonged to it (`row_into_view`). This is so after a key, after sorting
and for a row that the app sets. `Table::wanted` keeps this together with the key of the row, as only
the next layout knows how high the view is. There are three exceptions:

- **A click** moves the view only as far as it must (`Tree::pick`). Take a view that ends with half of
  row 9. A click on that half brings all of row 9 into view. With a row of room row 10 would be under the
  pointer then, and the second click of two would be for that one
  (`a_second_click_at_the_edge_is_for_the_same_row`).
- **A view lower than three rows** has no room for them.
- **A scroll area around the table** brings only the row itself into its view, as it asks the table for the
  place of that one row (`Node::focal`).

### Rows that go

A person selects five orders and then types in a filter. Two of the five are left on the screen. The
person presses "Delete". The app deletes what is in its `picked`. Is that five or two?

It is two. When a table gets its new rows, Kami takes the keys of those that are gone out of the
app's `picked` (`Scene::drop_gone_rows`). It would not be enough to do this before a command. The
handler of a plain button, a handler for keys and a text such as "5 selected" read `picked` too, and
Kami does not see that.

When the filter is taken off, the three rows are there again, but not selected. Otherwise a person
who goes on after the filter could delete rows that they no longer think of.

The app may show how many are selected. So `Scene::renew_rows` makes the window again after this. That
can take away more rows: if a folder goes, the table beside it shows no files any more, and a file
that was selected there is gone too. So it looks again after each new window, until nothing is
gone. An app that selects a row that is gone each time it builds its window would go on for ever.
So after 9 windows Kami takes the keys out once more and does not make another. The window then
counts as made, so keys, commands and menus still work. But the app's own texts, such as "1
selected", can still show what it set. It is a mistake in the app.

This is done for the tables that are in the window, and before each input for that window. So
`picked` can still have rows that are gone:

- **While the table is not in the window.** It may be on another tab, and has to keep what is
  selected there. Kami cannot tell that from a "Loading…" in its place. The app can, and empties
  `picked` itself.
- **In the function that builds the window,** the first time after rows went. The rows are known
  only when it is done.
- **In the handler that takes the rows away,** after it has done so.
- **In a second window** that uses the same `picked`, until the window with the table is made again.
- **In what is not input:** `App::on_background`, the function that prepares a job and
  those that take its result and its pieces, `on_export`, `on_event`, `on_close`, `can_close` and
  exported actions.
  Nothing renews the window before them. Before `on_document` only the main window is renewed
  (`Scene::hand_over`). The loop draws before it waits, so mostly nothing is old. But the
  handler that ran just before can have changed the rows, and a window beside the main one draws
  before each event, but after the 16th in a turn only at the next turn.

This has a price. A table that is empty while the app reads its rows again loses what was selected.
Kami cannot tell that from a folder that is really empty.

**Where the keys go on.** If the row of the lead goes, `Table::gap_after` notes the place between
its neighbours. **Down** goes to the row after it and **Up** to the one before. If other rows are
still selected, the keys go on from the first of those. If none of the old rows is left, as in
another folder, **Down** starts at the first row and **Up** at the last.

### Where the rows go

The first row in view that is still there keeps its place on the screen, also if rows come or
go above it. So a folder can be read again while somebody scrolls in it. At the very top a list
or a table stays at the top, so that a new first row shows. For the rest the two differ:

| | A list | A table |
| --- | --- | --- |
| No row in view is left, but others are | It stays as many rows from the top as before | It stays at one right beside them, or at the first or the last of all. If those are gone too, it starts at the top |
| None of the old rows is left | It starts at the top | It starts at the top |
| The rows were sorted | It goes with the first row that was in view | It stays as far down as it was, and only follows the row that keys go on from, if that was in view |
| The chosen row | Is brought into view, unless the list was left alone, see above | Is not looked at, except after sorting, or when the app chooses another one. Then it comes into view with a row of room |

A list cannot see that it was sorted, as it only gets rows. A table is told by which column.

### A table reads what is on screen

A table is one element, however many rows it has. The app keeps the rows (`Rows`), and the
table asks for them by their place. **Rows that were given never change.** After a change the
app gives other ones with `Tree::table`. Until then the table works on with the ones it has, so
a layout in between changes nothing.

- **For a picture** the table reads the rows on screen once, after it was placed
  (`Node::read_rows`). Painting and describing use what was read then, so both show the same.
- **To find a row** by its key, as for a click or a selection, the table reads the keys of all
  rows once, when it first has to. The table of the next window takes this over if it has the
  same `Rc` of rows.

At most 2²⁰ rows can be reached, and a table has at most 16 columns.

**Columns go by a key too.** Each cell names its column by that key, and so do the sorting and the
focus on a name. So an app can hide a column or change the order, and the texts, the mark and the
focus stay with the right one.

## A worked example

A list has the rows 1 to 30, and was not scrolled. Picture A is on screen, and the pointer is on
its third line. There the person sees row 3.

```mermaid
sequenceDiagram
    participant P as Person
    participant D as Desktop
    participant T as Tree
    Note over D,T: picture A is shown: line 3 has row 3
    T->>T: rows 101, 102, 103 come above
    Note over T: in the layout, line 3 has row 103
    P->>T: press at line 3
    Note over T: remember row 3, at line 3
    T->>D: picture B
    D->>T: FrameDone: B is shown
    P->>T: release at line 3
    Note over T: choose row 3, now at line 6
```

**Figure 1. A click that spans two pictures.** The person pressed what picture A showed.

1. The rows change to 101, 102, 103, 1, 2, 3 and so on. The list is at the very top and stays
   there. So line 3 of the layout has row 103.
2. The press asks `row_at`. `shown` is picture A, and it has row 3 at this point. Row 3 still
   exists. It is remembered with its place.
3. Picture B is painted and sent, and `FrameDone` makes it `shown`. Now the person sees row 103
   under the pointer.
4. The release finds the pointer at the old place of row 3, and chooses row 3. It is at line 6
   and is highlighted there.

If the pointer had gone to line 6 with the row, that would count too. On line 4 the release
would choose nothing. If row 3 had been removed, nothing would be chosen either.

Suppose now that the desktop had dropped picture B before the press. Picture A has row 3 at line
3, and B has row 103. The tree does not know which one the person sees, and the press is for
nothing. `a_click_counts_if_a_picture_comes_between_press_and_release` and
`after_a_drop_only_a_row_that_did_not_move_is_sure` run through such cases.

## Failure

- **The desktop says nothing of a picture.** The one before still counts. So a click is for
  what that one showed.
- **A click after a dropped picture** can be lost where rows moved. The person has to click
  again. Kami paints anew after `Discarded`, so there is a next picture.
- **Another size of the window.** If only the size changes between the press and the release,
  the click is cancelled (`Scene::interrupt`), on a row and on a button. If a state changed as well,
  there is a new tree, and that keeps the press.
- **An app that uses `sumi-ui` without Kami** and calls `show`, `enable` or `modal` on its tree ends
  a press with that, on whichever element.
- **Rows that change after all.** If an app changes the rows that it gave to a table, the table
  may show or select wrong ones. Nothing else in the window suffers
  (`rows_that_are_wrong_do_no_harm`).
- **The desktop does not answer a paste.** After 2 seconds the letters go on without the text. A Return
  or a click on a button that waited does nothing. The person sees the field and presses it again.
- **A picture takes long after a lost paste**, as the app is busy. Until 500 ms after
  it is on the screen no Return and no click on a button does anything.
- **The clipboard of the desktop is gone.** The app goes on without one, and nothing waits any
  more.
- **The text of another document in the same state.** If background work puts it there while a
  paste waits, without a file from the desktop, the field is the same one for Kami, and the paste
  goes into that text.
- **An id that is used again.** If an app gives another file the id of an old one, a click can
  be for the wrong file. Nothing can notice that.
- **Everything that is not a row.** A button that moves under the pointer is still found by its
  new place, if the press comes in a later batch than the change and before its picture. Within
  one batch it is not. Nor is it if the app gave it [a version](#a-press-only-for-what-was-seen) and that
  has changed.
- **A window that cannot be made.** If the update before an input fails, a key does nothing. At a
  press or the wheel the error ends the app, as the next update would. A window beside the main
  one is only closed.

## What it guarantees

The first five are [invariant D7l](../../invariants.md). The others name theirs, if they have one.

| Rule | Held by | Checked by |
| --- | --- | --- |
| A click in a list chooses the row that the person saw at the press, or nothing | `Tree::row_at`, `press_of`, `release_row` | `a_click_in_a_list_is_for_the_row_on_screen`, `a_click_counts_if_a_picture_comes_between_press_and_release`, `a_click_is_for_nothing_where_the_list_was_not_on_screen` |
| A menu of the right button is for that row too, and opens only if it is there and selected | `Scene::hold`, `Scene::button`, `Scene::has_item` | `a_click_in_a_list_is_for_the_row_on_screen` in Kami, `a_menu_opens_only_for_a_row_that_is_still_there_and_selected`, `what_the_app_does_at_a_right_click_can_take_the_row_away` |
| After a dropped picture only a row that did not move counts | `Tree::picture_ended`, `same` | `after_a_drop_only_a_row_that_did_not_move_is_sure` |
| A press in a table is for the row that the person saw, or for nothing. Without Kami this is a convention | `Tree::table_at`, `Scene::look`, `Scene::press_row` | `a_click_in_a_table_is_for_the_row_on_screen_too`, `a_press_on_a_row_is_for_the_one_that_was_seen`, `a_range_goes_to_the_row_that_was_seen`, `a_release_leaves_only_the_row_that_was_seen` |
| A press in a `Paragraph` is for the letters that the person saw there, or for nothing ([D7l](../../invariants.md)) | `Tree::text_at`, `Tree::press_text`, `same_texts` | `a_press_is_for_the_letters_on_the_screen`, `a_press_on_a_dropped_first_picture_counts`, `a_press_that_waited_is_for_what_was_on_the_screen` |
| What is selected in a `Paragraph` stays the same letters, or goes ([D7s](../../invariants.md)) | `Selected::follow` | `a_selection_follows_its_letters`, `a_selection_in_replaced_text_is_gone` |
| When a text with the focus goes, the keys are at the area around it if that still has its bar, or else where the person was just before the text | `Tree::focus`, `Tree::retain_controls`, `Tree::layout`, `Tree::give_back` | `the_keys_go_on_when_a_text_with_the_focus_is_gone`, `the_keys_pass_an_area_that_loses_its_bar`, `the_keys_of_anything_but_a_text_go_with_it`, `the_keys_go_back_to_where_the_person_was_last`, `return_presses_nothing_from_before_the_last_thing`, `the_field_has_the_keys_again_when_a_long_text_goes`, `a_dialog_gives_the_keys_back_to_the_field_if_the_text_is_gone` |
| In one batch a press on the name of a column is for the one that was there before the first input, or for nothing | `Scene::look`, `Scene::hold` | `a_press_on_a_name_is_for_the_column_that_was_seen`, `a_row_or_a_name_that_is_not_there_at_the_press_is_not_held` |
| What is selected in a table is in the table ([D7r](../../invariants.md)) | `Scene::drop_gone_rows` | `rows_that_go_are_not_selected_any_more`, `rows_that_go_with_a_selected_one_are_not_selected_any_more`, `an_app_that_selects_a_row_that_is_gone_again_and_again_does_not_hang`, `linked_tables_give_the_app_no_row_that_is_gone` |
| A click on a button, a choice, a tab or the name of a column acts once, whatever changes beside it ([D7l](../../invariants.md)) | `Tree::ends_click`, `Scene::ends`, `Scene::holds` | `a_click_counts_whatever_changes_beside_it`, `a_click_counts_where_it_was_and_where_it_is`, `a_click_counts_after_a_layout_and_in_the_next_tree`, `a_button_with_a_menu_opens_it_where_the_button_is_now` |
| It does nothing if that is gone, disabled, behind a dialog or out of view, or if something else to press is there now | `Scene::there`, `Tree::ends_click`, `Tree::name_place` | `a_click_on_what_is_gone_or_behind_a_dialog_is_for_nothing`, `a_click_on_what_is_out_of_view_is_for_nothing`, `a_click_on_a_name_that_is_out_of_view_is_for_nothing`, `a_click_is_for_nothing_where_something_else_to_press_is_now`, `a_box_or_a_choice_of_another_order_is_not_the_one_that_was_pressed`, `a_button_with_another_name_is_the_same_one_only_with_a_key` |
| It never turns back what the app or a key has turned over | `Scene::holds`, `Tree::holds` | `a_click_never_turns_off_what_the_person_saw_off`, `a_command_button_never_turns_back_what_was_turned_meanwhile`, `a_click_on_a_name_is_for_the_order_that_was_seen`, `a_click_does_not_turn_back_what_was_turned_meanwhile` |
| A command or a menu is for what had the focus at the press | `Scene::holds` | `a_command_button_does_nothing_if_the_focus_moves` |
| What looks pressed can still act | `Tree::holds`, `Scene::end_lost_click` | `what_is_pressed_looks_so_until_it_can_not_act`, `a_press_without_a_release_ends_at_the_next_one` |
| The keys go on at the place of a row that went | `Table::gap_after` | `the_keys_go_on_where_the_last_row_was`, `the_view_stays_when_the_row_of_the_lead_goes` |
| A press on an element with a version is for the version that was on the screen, or for nothing ([D7l](../../invariants.md)) | `Scene::as_shown`, `Scene::key_as_shown`, `Tree::saw` | `a_key_counts_from_when_the_new_version_is_on_screen`, `a_key_in_the_batch_of_the_change_does_not_count`, `a_click_counts_if_the_version_is_the_same_from_the_press_to_the_release`, `input_that_waits_goes_by_what_was_on_screen_when_it_came`, `text_and_the_other_keys_need_no_picture` |
| It counts only while all that belongs to it is whole in view | `Scene::saw_all`, `Tree::saw_whole` | `a_press_counts_only_while_what_belongs_to_it_is_in_view`, `what_belongs_to_a_click_is_in_view_from_the_press_to_the_release`, `what_is_scrolled_into_view_after_the_press_was_not_seen_at_it`, `of_two_with_the_same_key_both_have_to_be_in_view` |
| It counts only if the message was on the screen for long enough | `Scene::saw_long`, `Scene::seen_at` | `a_press_counts_when_the_message_was_there_long_enough`, `a_press_that_is_handled_late_is_as_early_as_it_was`, `a_press_can_wait_for_more_than_one`, `a_press_behind_a_lost_paste_waits_for_both`, `without_a_time_nobody_knows_whether_it_was_long_enough` |
| An element hears of a focus that the person did not give it, before the next key | `Scene::update`, `Scene::focus_unseen` | `an_element_hears_of_a_focus_that_the_person_did_not_give_it`, `a_tab_to_what_nobody_has_seen_yet_is_unasked`, `a_click_on_what_nobody_has_seen_yet_is_unasked`, `a_click_is_for_what_goes_by_it_and_for_nothing_later`, `what_the_handler_changes_is_there_for_the_next_key` |
| An element with `key_in_window` is the same one in another row, and there is only one | `Controls::add` | `a_key_in_the_window_is_the_same_element_in_another_row`, `a_key_in_the_window_is_there_once`, `a_key_is_for_the_window_only_if_it_was_the_last_one_given`, `a_click_from_before_a_dialog_does_not_end_in_it` |
| In one batch a press is for the element that was there before the first input, or for nothing ([D7l](../../invariants.md)) | `Scene::look`, `Scene::there` | `a_click_is_for_the_element_that_was_seen`, `a_press_on_what_has_gone_does_nothing`, `a_new_state_is_not_the_one_that_was_seen` |
| Fast input does the same as slow input | `Scene::renew`, `Scene::button` | `fast_input_does_the_same_as_slow_input` |
| What comes after a copy, a cut or a paste is handled after the answer or the end of the wait, in its order ([D7s](../../invariants.md)) | `Clipboard`, `Hold` | `what_is_typed_after_a_paste_comes_after_a_slow_text`, `a_cut_is_done_before_what_is_typed_after_it`, `a_slow_desktop_does_the_same_as_a_quick_one` |
| A letter right after a **Tab**, a click or a dialog that opens or closes is for the field that has the focus then ([D7s](../../invariants.md)) | `draw`, `TextOwner` | `letters_right_after_tab_reach_the_field`, `letters_right_after_a_click_reach_the_field`, `letters_go_to_a_dialog_that_opens_and_to_the_field_behind_one_that_closes`, `the_text_mode_is_asked_for_once` |
| A letter, a paste or a Return on a text to read brings the focus back to the field, and the Return does nothing else ([D7s](../../invariants.md)) | `Scene::field_to_type`, `Scene::go_to_type`, `Scene::text_uses` | `a_letter_after_a_selection_goes_to_the_field`, `a_paste_after_a_selection_goes_to_the_field`, `enter_after_a_selection_goes_to_the_field_and_asks_nothing`, `typing_goes_back_to_the_field_from_before`, `without_a_field_the_keys_stay_with_the_text`, `a_letter_that_the_app_uses_does_not_go_to_the_field`, `letters_for_a_field_do_not_go_to_another_one` |
| Letters for a password come into no other field ([D7s](../../invariants.md)) | `Hands`, `Scene::goes_nowhere` | `what_follows_a_password_is_never_shown_elsewhere`, `what_is_typed_for_a_password_that_goes_comes_nowhere`, `a_key_that_was_held_for_a_password_does_nothing_later`, `a_password_that_was_left_holds_nothing_back`, `nobody_leaves_a_password_by_a_dialog`, `a_dialog_over_a_password_takes_no_key_at_first`, `each_dialog_over_a_password_begins_the_time_anew`, `a_field_that_comes_into_an_open_dialog_gets_no_letters_for_a_password`, `a_password_behind_a_dialog_is_not_the_one_they_type_for`, `slow_letters_for_a_password_that_is_gone_come_nowhere`, `a_dialog_after_a_password_that_is_gone`, `shift_is_a_key_but_ends_nothing`, `a_held_key_begins_the_pause_anew_each_time`, `a_return_that_the_password_took_leaves_it`, `a_new_password_is_not_the_one_that_took_the_return`, `whoever_goes_back_after_the_return_types_for_the_password`, `a_return_that_the_password_refuses_does_not_leave_it`, `if_kami_moves_the_focus_it_goes_to_the_password`, `if_the_field_of_the_app_goes_the_letters_go_to_the_password`, `what_the_app_asks_for_goes_before_the_password`, `whoever_has_seen_a_move_by_the_app_has_left_the_password`, `a_click_that_moves_no_focus_leaves_no_password`, `a_move_by_the_app_counts_only_while_the_password_is_there`, `a_click_or_tab_to_a_list_or_a_button_is_a_choice_too` |
| Each letter comes into the field in which the person was last, also after a dialog, or nowhere ([D7s](../../invariants.md)) | `Tree::last_typed`, `Tree::give_back` | `after_a_dialog_the_letters_go_where_they_went_before`, `every_letter_lands_where_the_person_typed_or_nowhere` |
| Return and Space on a label or a text do not go around what the field or the area waits for ([D7l](../../invariants.md)) | `Scene::key`, `Scene::element_as_shown`, `Tree::is_named` | `no_key_on_a_label_goes_around_what_the_field_waits_for`, `an_area_hears_no_key_before_what_it_waits_for_is_seen`, `a_label_without_a_letter_stops_the_question` |
| No held key removes a label in a field, and none is removed that was not marked before | `Scene::go_to_label`, `Scene::label_key` | `a_held_backspace_does_not_eat_labels`, `backspace_marks_before_it_removes` |
| Behind a paste without a text nothing acts until the window has shown that ([D7s](../../invariants.md)) | `Scene::held_back`, `Scene::only_types`, `Clipboard::cancel` | `behind_a_lost_paste_no_label_is_pressed_or_removed`, `behind_a_lost_paste_nothing_acts`, `behind_a_lost_paste_the_app_hears_no_key_of_a_text`, `what_is_only_typed_goes_on_behind_a_lost_paste`, `it_ends_when_the_person_has_seen_it`, `a_return_that_was_pressed_blind_sends_nothing`, `a_held_key_that_was_left_out_does_nothing_until_it_is_pressed_anew`, `a_loss_counts_from_its_own_time`, `a_menu_counts_as_it_is_at_the_paste`, `however_the_input_is_cut_the_same_happens`, `a_paste_in_the_middle_of_a_batch_is_lost` |
| The person is told of a copy or a paste that came to nothing, for two seconds or until a click on that ([D7s](../../invariants.md)) | `Strip` in `sumi-window`, `Scene::copy_lost`, `Scene::tick` | `it_stays_two_seconds_and_goes_with_a_picture_of_its_own`, `no_key_and_no_click_elsewhere_takes_it_away`, `a_click_on_it_takes_it_away_and_does_nothing_else`, `the_loops_wake_up_to_take_it_away`, `both_times_begin_when_it_is_on_the_screen`, `a_copy_that_put_nothing_on_the_clipboard_is_told`, `what_went_through_is_not_called_nothing`, `a_lost_copy_does_not_hide_a_lost_paste`, `another_window_of_the_app_says_it_too` |
| The strip covers neither what has the focus, a dialog or a menu, nor what a press waits for. It covers a `Paragraph` with the focus only if no other place is free. A press where it is seen is for nothing below | `Scene::lay_strip`, `Scene::under_strip` | `it_is_whole_or_loses_its_last_sentence_at_any_size`, `it_covers_no_field_with_the_caret_if_there_is_another_place`, `it_covers_a_text_with_the_focus_only_without_another_place`, `it_leaves_the_open_menu_in_sight`, `it_leaves_the_dialog_and_what_has_the_focus_in_sight`, `it_leaves_in_sight_what_a_press_waits_for`, `it_may_be_over_an_area_whose_lines_are_out_of_view`, `a_press_on_it_is_for_nothing_below`, `a_press_where_it_is_still_seen_is_for_nothing_below`, `a_release_on_it_ends_what_was_pressed_before` |
| An accent is only for a letter in the same element ([D7s](../../invariants.md)) | `Scene::own_edit`, `Scene::keep_accent` | `an_accent_does_not_come_along_to_another_element`, `an_accent_ends_when_the_app_moves_the_focus`, `an_accent_that_was_called_off_does_not_come_back` |
| A press that waited is for what was there, and for the rows on the screen, when it came ([D7l](../../invariants.md)) | `Scene::look_at`, `Scene::dispatch_seen`, `Tree::look_at` | `a_click_that_waits_is_for_what_was_seen`, `a_click_that_waits_is_for_the_rows_of_its_moment`, `a_press_that_waited_acts_once_on_the_rows_that_the_app_has_left` |
| What waited does nothing to a dialog that is newer ([D7p](../../invariants.md)) | `Scene::asks_since` | `a_dialog_that_opens_meanwhile_gets_nothing_that_waited`, `a_dialog_that_a_waiting_key_opens_is_not_answered_by_the_next_one`, `a_dialog_that_was_seen_gets_what_waited` |
| Input does not reach what is behind a dialog, also in the batch that opens it ([D7p](../../invariants.md)) | `Tree::active`, `Scene::there` | `no_click_gets_behind_a_dialog`, `the_wheel_and_the_keys_stay_in_the_dialog`, `a_dropped_text_does_not_get_behind_a_dialog`, `the_clipboard_of_the_desktop_stays_in_the_dialog` |
| A press on what is not there counts for nothing, also if it is there again at the release | `Scene::button` | `what_is_not_there_at_the_press_is_not_held` |
| The focus goes into a dialog and back | `Scene::open_dialog` | `the_focus_goes_into_a_dialog_and_back`, `a_dialog_can_replace_another_or_lose_what_had_the_focus`, `a_dialog_and_autofocus_agree` |
| No file comes while a dialog is open, and none is read ([D7p](../../invariants.md)) | `Scene::takes_document`, `Scene::hand_over` | `no_other_document_comes_while_a_dialog_is_open`, `a_file_is_not_read_while_a_dialog_is_open`. That the run loop asks before it opens the picker has no test |
| What waits goes on before the app reads another file ([D7s](../../invariants.md)) | `Clipboard::document` | `what_waits_is_for_the_old_document`, `a_dialog_that_a_waiting_key_opens_keeps_another_document_out` |
| Only a document that came ends the old one. An app that is ready to end reads none | `Clipboard::document` | `only_a_document_that_came_ends_the_old_one`, `an_app_that_is_ready_to_end_reads_no_document` |
| The arrow keys go on from what the app has selected | `Tree::choose` | `the_arrows_go_on_from_what_the_app_has_selected` |
| A handler has what the input before it left | `Scene::renew` | `a_handler_has_what_was_typed_just_before`, `a_click_after_many_changes_has_what_they_left` |
| A key or a press is for the rows that `on_key` or `on_point` has left | `Scene::key`, `Scene::button` | `a_key_is_for_the_rows_that_on_key_has_left`, `a_key_is_for_nothing_if_on_key_takes_the_element_away`, `a_press_is_for_the_rows_that_on_point_has_left` |
| A picture that the desktop refused does not count | `draw` | `a_refused_picture_is_not_what_the_person_saw` |
| A table reads only the rows on screen for a picture | `Node::read_rows` | `a_table_asks_only_for_rows_on_screen` |
| A row that a key, sorting or the app brings into view in a table has the ones above and below it in view too, if there is room for three. A click moves the view only as far as it must | `row_into_view`, `Tree::pick` | `a_row_that_comes_into_view_does_not_stand_at_the_edge`, `a_click_moves_the_view_only_as_far_as_it_must`, `a_low_view_stays_where_it_is_for_a_row_that_it_shows` |
| The rows in view stay where they are when others come or go above | `Node::follow_rows`, `Table::follow` | `rows_added_or_removed_above_leave_a_list_where_it_is`, `rows_that_come_or_go_beside_the_view_do_not_move_it` |

`fast_input_does_the_same_as_slow_input` gives the same random input to two windows, once in one
batch and once with a picture after each event. Then what ran, the state of the app and all pixels
have to be equal. It compares up to the first press where something else would be at the point
after a picture. Some of its windows have one or two dialogs, or a table. It leaves out the field
that opens another one during typing. A click there seldom meets a table that has just changed. So
`fast_keys_in_a_table_do_the_same_as_slow_ones` and the other tests in `batches/tables.rs` do
that.

`a_click_acts_by_the_rule_whatever_changes` presses and releases at random in windows whose lines
come, go, move, get other names or are disabled in between, with and without keys. A small model of
the rule above says what each release has to do. Tables, tabs and dialogs that answer something are
not in it.

`a_slow_desktop_does_the_same_as_a_quick_one` does the like for the clipboard. It gives the same
random keys, clicks, drags, copies and pastes to a window with a slow desktop and to one that never
waits, and compares the texts and what ran. The second one is told which input came behind a lost
paste, and has a list of its own of what may go on there. It leaves out dialogs, as what waited does nothing to a
new one.

`any_keys_do_the_same_at_any_pace` types 300 random sequences of keys in a window with two fields, a
password, a dialog and a menu, with a picture after each key, with none until the end, and all in one
batch. The texts have to be the same. The model of `windowd` in these tests makes text only for a window
that has asked. In a guest `elements-check` types a letter right after a **Tab** into three fields, and
[it arrives](../../engineering/kami/element-checks.md#letters-right-after-tab).

No host test runs the lines of the run loop that pass on `FrameDone` and `Discarded`, or those that
call `Clipboard` or `Scene::window_focus`. In a guest,
`cargo xtask test --boots`, `editor-check` and `applications-check` pass on both architectures.
They type and click in Kami windows. `editor-check` opens "New View" with Return, the only check of
`Views` with a key in a guest; `applications-check` opens a second window with a click.
`editor-check` also types right after a paste in Edit, before the desktop has answered, and
compares the saved text. On x86_64 this failed in a Kami that does not
wait; on ARM nobody has tried that. Another part, a paste and then Ctrl+W, passed there too. It
shows only that the question about unsaved changes comes and stays open. `editor-check` also sends
Super+V with an empty clipboard, and Return and a letter at once, in the terminal and in Edit: the
Return must do nothing. In the terminal more Returns follow until the desktop has refused the paste.
And it types for the window behind a detached one, half a second after Detach
([D7e](../../invariants.md)). [`elements-check`](../../engineering/kami/element-checks.md)
uses a `Table` in the test app Print Shop by keys and by mouse: it scrolls, sorts and selects two rows.

No step in these boots clicks while rows move or after a dropped picture, checks what several inputs
in one batch do, or opens a `Dialog`. No app has a `Dialog` yet.

## Costs

**Derived.** A picture is remembered as one rectangle and one id for each visible row, and one id
for each list or table that was seen. At most three pictures are kept. Their size does not depend on
how many rows there are. A dropped picture compares each visible row of a list with each one of the
picture before. A list looks a row up by going through all of them. A table makes an index of all
its keys instead, once for the same rows.

Each input in a batch that follows a change costs one update of the window: the app's function
that builds the views, and a layout of what is different. Typing in a field does not, unless the
app has a handler for it.

**Measured.** A table with three columns in a window of 800 × 600, on an Apple M5 Max, as a
program of the host in a release build. Each number is the median of 41.

| | 50 rows | 50,000 rows | 2²⁰ rows |
| --- | --- | --- | --- |
| A picture | 0.33 ms | 0.32 ms | 0.34 ms |
| The first look for a row, with the index | under 0.001 ms | 0.43 ms | 16 ms |
| Other rows while scrolled down: next window and layout | 0.006 ms | 0.44 ms | 12 ms |

The program that measured this is not in the repository. Since then the table reads one key
more for each row on screen, and that was not measured again.

The example `keypress` measures a whole step in a Kami window with a table and a status bar: the
input, the update and the picture, in a window of 640 × 480.

| | 5,000 rows | 50,000 rows |
| --- | --- | --- |
| An arrow key | 0.17 ms | 0.16 ms |
| A click | 0.15 ms | 0.14 ms |
| A turn of the wheel | 0.18 ms | 0.18 ms |
| The other order | 0.35 ms | 1.1 ms |
| Select all, or one after that | 0.27 ms | 1.2 ms |
| A turn of the wheel, all selected | 0.19 ms | 0.18 ms |
| Another text in the status bar, all selected | 0.24 ms | 1.0 ms |
| A click with Ctrl, all selected | 0.36 ms | 2.4 ms |
| The other order, all selected | 0.42 ms | 2.0 ms |

Each number is the middle one of three runs, and each run gives the median of 200 steps. It ran in
a release build on the same Mac while other programs were busy (a load of 13 to 18). A key, a
click and a turn of the wheel do not depend on the number of rows. What does is another order, as
all keys are read again, and the set of selected rows: a click with **Ctrl** copies it, and each
new window looks each of its keys up once. The rows of this program are not kept in a list, so
nothing here is copied or sorted. An app pays that on top.

```sh
cargo run --release --manifest-path user-std/Cargo.toml -p kami --example keypress
```

## Alternatives considered

- **Look the row up in the layout.** This is the simplest, and it is wrong for as long as a
  picture is on its way.
- **Look it up again at the release.** Then a picture that comes between press and release
  changes the row under the pointer, and the click is lost or is for another one.
- **End the press of a button when the window changes.** Kami did this. In an app that shows
  each piece of an answer as it comes, a click on "Stop" was lost if a piece came during it.
- **Let a button act at the press.** Then nothing can come in between. But a person could not
  change their mind any more by moving away before they let go.
- **Let a dropped picture count as never shown.** It can have been on screen, and then the click
  would be for a row that the person did not see.
- **Give a click to the handler of the picture on screen.** That handler has old values. Whoever
  types a letter and clicks "Save" at once would save without the letter.
- **Hold changes back until a picture is shown.** The window would then disagree with the state
  of the app, which is what a declarative framework is there to avoid.
- **Let the proof of a paste be good for longer, and do not wait.** Then the paste is not refused,
  but the Return still comes before the text.
- **An element for each row of a table.** Everything else in a window works like this. But with
  50,000 rows the app would build all of them again for each letter that somebody types.

## Summary

In the example the person pressed row 3 and got row 3, although another row was at that place in the
layout, and a third state came on screen before the release. This works because the tree keeps what each
picture showed, and because rows go by their ids. Where the tree cannot know what was on screen, a click
is for nothing. Other elements have such a memory only if the app gives them a version. For the rest
Kami notes what is at each point before a batch changes anything, and runs each input on the newest
window. A press on one of them goes on through any new window, as long as it is the same element. What
comes after a copy, a cut or a paste waits for the desktop's answer, with a note of what was on the
screen.

For a table the same goes for what is selected: a row that is gone is not selected.

**Implementation.** Start with `Tree::row_at` in `pictures.rs`. Then `Node::follow_rows` in
`paint.rs`, `Table::follow` and `Rows` in `table.rs`, all in `user-std/sumi-ui/src/`, and
`Scene::look` in `seen.rs`, `Scene::button` and `Scene::renew` in `menu.rs`, and `tables.rs`, all
in `user-std/kami/src/`.

**Evidence.** The host tests in `pictures.rs`, `presses.rs`, `table.rs`, `scrolling.rs` and
`selecting.rs` of `user-std/sumi-ui/src/tests/`, in `pointer_input.rs`, `selecting.rs`, `batches.rs`,
`batches/clicks.rs`,
`batches/shown.rs`, `batches/tables.rs`, `clipboard/tests.rs`, `clipboard/tests/cuts.rs`,
`clipboard/tests/lost.rs`, `clipboard/tests/typing.rs`, `clipboard/tests/views.rs` and `draw.rs` of
`user-std/kami/src/runtime/`, and in `tables.rs` and `views.rs` of `user-std/kami/tests/`.

**Further reading.**

- [Layout and measuring](layout-and-measuring.md), for how the places are worked out.
- [What a click or a key is for](../../developers/kami/clicks-and-keys.md) and [Show rows in a
  table](../../developers/kami/table.md), for the author of an app.
- [Scroll, and show thousands of elements](../../developers/kami/long-windows.md#keep-the-place),
  for the author of an app.
- [How a window describes itself](describing-windows.md), which gives the rows of a table to a
  reader.
