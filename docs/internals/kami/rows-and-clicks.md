---
title: "Rows: which are read, which stay, and which one a click is for"
description: How a list or a table keeps its place while its rows change, how a table of 50,000 rows reads only a few, and which row a click chooses.
audience: internals
subsystem: kami
topic: rows-and-clicks
status: current
verified_at: "d8f2d80f3d2a4ead9af7fa388ae13ffd3ce5e6b6"
order: 15
sources:
  - user-std/sumi-ui/src/pictures.rs
  - user-std/sumi-ui/src/table.rs
  - user-std/sumi-ui/src/paint.rs
  - user-std/sumi-ui/src/scrollbar.rs
  - user-std/sumi-ui/src/layout.rs
  - user-std/sumi-ui/src/edit.rs
  - user-std/sumi-ui/src/lib.rs
  - user-std/sumi-ui/src/tests/pictures.rs
  - user-std/sumi-ui/src/tests/table.rs
  - user-std/sumi-ui/src/tests/scrolling.rs
  - user-std/kami/src/lib.rs
  - user-std/kami/src/menu.rs
  - user-std/kami/src/runtime.rs
  - user-std/kami/src/runtime/auxiliary.rs
  - user-std/kami/src/runtime/pointer_input.rs
---

# Rows: which are read, which stay, and which one a click is for

A window shows the files of a folder. Somebody moves the pointer to the third one, to delete it.
At that moment a download ends, and three new files come in above it. The person sees the third
file, presses, and lets go. Which file is selected now?

If the window simply looks up what is at that point, it can be a file that nobody has seen
there. This chapter explains how Kami avoids that. It also explains what makes the rows stay
where they are, and how a table can have 50,000 of them and read only a few.

**Prerequisites.** You should know [how a window is laid out](layout-and-measuring.md): an
app gives a whole new tree after each change, and a layout gives each element its place.

**After reading this chapter you should be able to:**

- say which row a click is for while the rows change, and when it is for none;
- say what a dropped picture means for a click;
- say where a list and a table are after their rows changed;
- say which rows a table reads, and when;
- find the code and the tests that hold invariant D7l.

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
of `sumi-ui`. **Kami has no view for a table yet**, so no app has one.

### The pictures

`Pictures` (`pictures.rs`) holds up to three of them. Each is a map from a list or table to its
visible rows, with the part of each row that could be seen.

| Field | Which picture | Set by |
| --- | --- | --- |
| `painted` | The one painted last | `Tree::paint` |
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

- `draw` in `runtime/auxiliary.rs` calls `picture_sent` when a picture was handed over.
- `picture` in the same file turns the desktop's `FrameDone` and `Discarded` into
  `picture_ended`. The run loop in `runtime.rs` calls it for the main window, and `Surface`
  for the others. These events come in order with the input. So a press that came before
  `FrameDone` is still for the picture before.

For the right button `Scene::pointer_with` in `menu.rs` asks `row_at` itself.

### A dropped picture

`Discarded` says that the desktop dropped a picture. It can still have been on screen: the
desktop also drops one that it took over just before, as when the window gets another size.
The message does not say which it was. So `shown` becomes what the dropped picture and the one
before have in common: the places where both show the same row. Everywhere else a click is for
nothing, until the next picture is shown.

If the very first picture is dropped, there is none before it, and it counts itself.

### A press and its release

They are two events, and new rows or a new picture can come between them.

**In a list with the left button** the press remembers the row and its place (`press_row`).
The release chooses that row if it still exists and the pointer is still on the list, and
there at the old place or on the row where it is now (`release_row`). If not, no row is chosen,
and keys go on from the one before.

**With the right button** Kami remembers the row at the press. At the release the menu opens for
it, if the row still exists, the pointer is still on the list, and it moved no more than 4
pixels.

**In a table** nothing is remembered. A table selects at the press: whoever shows it asks
`table_at` which row is there, *before* `press`, and then calls `pick` with its key. The
release does nothing. `table_at` uses `row_at`, so it names the row on screen. But the order
of the calls is up to whoever makes them: nothing in `sumi-ui` holds it. A press on a scroll
bar can move the rows, and after that `table_at` gives nothing until the next layout.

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

### Where the rows go

The first row in view that is still there keeps its place on the screen, also if rows come or
go above it. So a folder can be read again while somebody scrolls in it. At the very top a list
or a table stays at the top, so that a new first row shows. For the rest the two differ:

| | A list | A table |
| --- | --- | --- |
| No row in view is left, but others are | It stays as many rows from the top as before | It stays at one right beside them, or at the first or the last of all. If those are gone too, it starts at the top |
| None of the old rows is left | It starts at the top | It starts at the top |
| The rows were sorted | It goes with the first row that was in view | It stays as far down as it was, and only follows the row that keys go on from, if that was in view |
| The chosen row | Is brought into view, unless the list was left alone, see above | Is not looked at, except after sorting |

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
  the click is cancelled (`Scene::interrupt`). If a state changed as well, there is a new tree,
  and that keeps the press.
- **Rows that change after all.** If an app changes the rows that it gave to a table, the table
  may show or select wrong ones. Nothing else in the window suffers
  (`rows_that_are_wrong_do_no_harm`).
- **An id that is used again.** If an app gives another file the id of an old one, a click can
  be for the wrong file. Nothing can notice that.
- **Everything that is not a row.** A button that moves under the pointer in such a moment is
  still found by its new place.

## What it guarantees

The first four are [invariant D7l](../../invariants.md).

| Rule | Held by | Checked by |
| --- | --- | --- |
| A click in a list chooses the row that the person saw at the press, or nothing | `Tree::row_at`, `press_row`, `release_row` | `a_click_in_a_list_is_for_the_row_on_screen`, `a_click_counts_if_a_picture_comes_between_press_and_release`, `a_click_is_for_nothing_where_the_list_was_not_on_screen` |
| A menu of the right button is for that row too | `Scene::pointer_with` | `a_click_in_a_list_is_for_the_row_on_screen` in Kami |
| After a dropped picture only a row that did not move counts | `Tree::picture_ended`, `same` | `after_a_drop_only_a_row_that_did_not_move_is_sure` |
| `table_at` names the row on screen. That a click selects this one is a convention | `Tree::table_at` | `a_click_in_a_table_is_for_the_row_on_screen_too`, `a_click_in_a_table_is_for_the_row_at_the_press` |
| A table reads only the rows on screen for a picture | `Node::read_rows` | `a_table_asks_only_for_rows_on_screen` |
| The rows in view stay where they are when others come or go above | `Node::follow_rows`, `Table::follow` | `rows_added_or_removed_above_leave_a_list_where_it_is`, `rows_that_come_or_go_beside_the_view_do_not_move_it` |

No host test runs the lines of the run loop that pass on `FrameDone` and `Discarded`, and none
of this has been tried in a guest yet.

## Costs

**Derived.** A picture is remembered as one rectangle and one id for each visible row, and
there are at most three. It does not depend on how many rows there are. A dropped picture
compares each visible row of a list with each one of the picture before. A list looks a row up
by going through all of them. A table makes an index of all its keys instead, once for the same
rows.

**Measured.** A table with three columns in a window of 800 × 600, on an Apple M5 Max, as a
program of the host in a release build. Each number is the median of 41.

| | 50 rows | 50,000 rows | 2²⁰ rows |
| --- | --- | --- | --- |
| A picture | 0.33 ms | 0.32 ms | 0.34 ms |
| The first look for a row, with the index | under 0.001 ms | 0.43 ms | 16 ms |
| Other rows while scrolled down: next window and layout | 0.006 ms | 0.44 ms | 12 ms |

The program that measured this is not in the repository. Since then the table reads one key
more for each row on screen, and that was not measured again.

## Alternatives considered

- **Look the row up in the layout.** This is the simplest, and it is wrong for as long as a
  picture is on its way.
- **Look it up again at the release.** Then a picture that comes between press and release
  changes the row under the pointer, and the click is lost or is for another one.
- **Let a dropped picture count as never shown.** It can have been on screen, and then the click
  would be for a row that the person did not see.
- **Hold changes back until a picture is shown.** The window would then disagree with the state
  of the app, which is what a declarative framework is there to avoid.
- **An element for each row of a table.** Everything else in a window works like this. But with
  50,000 rows the app would build all of them again for each letter that somebody types.

## Summary

In the example the person pressed row 3 and got row 3, although another row was at that place
in the layout, and a third state came on screen before the release. This works because the
tree keeps what each picture showed, and because rows go by their ids. Where the tree cannot
know what was on screen, a click is for nothing.

**Implementation.** Start with `Tree::row_at` in `pictures.rs`. Then `Node::follow_rows` in
`paint.rs`, `Table::follow` and `Rows` in `table.rs`, all in `user-std/sumi-ui/src/`, and
`Scene::pointer_with` in `user-std/kami/src/menu.rs`.

**Evidence.** The host tests in `pictures.rs`, `table.rs` and `scrolling.rs` of
`user-std/sumi-ui/src/tests/`, and in `user-std/kami/src/runtime/pointer_input.rs`.

**Further reading.**

- [Layout and measuring](layout-and-measuring.md), for how the places are worked out.
- [Scroll, and show thousands of elements](../../developers/kami/long-windows.md#keep-the-place),
  for the author of an app.
- [How a window describes itself](describing-windows.md), which gives the rows of a table to a
  reader.
