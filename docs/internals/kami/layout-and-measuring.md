---
title: "Layout and measuring: only what changed"
description: How Kami lays out a window of any number of elements, what it keeps from one picture to the next, and what that saves.
audience: internals
subsystem: kami
topic: layout-and-measuring
status: current
verified_at: "b6dcf4fc6dd4e3b9fba0e2bad595c80c05777a2f"
order: 10
sources:
  - user-std/sumi-ui/src/lib.rs
  - user-std/sumi-ui/src/layout.rs
  - user-std/sumi-ui/src/texts.rs
  - user-std/sumi-ui/src/flow.rs
  - user-std/sumi-ui/src/rich.rs
  - user-std/sumi-ui/src/paint.rs
  - user-std/sumi-ui/src/scrollbar.rs
  - user-std/sumi-ui/src/selecting.rs
  - user-std/sumi-ui/src/edit.rs
  - user-std/sumi-ui/src/tests.rs
  - user-std/sumi-ui/src/tests/scrolling.rs
  - user-std/sumi-ui/src/tests/flow.rs
  - user-std/sumi-ui/src/tests/following.rs
  - user-std/sumi-ui/src/tests/looks.rs
  - user-std/sumi-ui/src/tests/rich.rs
  - user-std/sumi-ui/src/tests/selecting.rs
  - user-std/sumi-gfx/src/appearance.rs
  - user-std/sumi-gfx/src/text.rs
  - user-std/sumi-gfx/src/text/breaks.rs
  - user-std/sumi-gfx/src/text/tests.rs
  - user-std/kami/src/lib.rs
  - user-std/kami/src/runtime/selecting.rs
  - crates/sumi-style/src/lib.rs
  - user-std/kami/src/menu.rs
  - user-std/kami/src/view.rs
  - user-std/kami/tests/views.rs
  - user-std/kami/examples/keypress.rs
---

# Layout and measuring: only what changed

A window shows 5,000 labels and buttons, and a person types a letter in a field above them.
One label repeats what is typed. Nothing else changes. Yet an app that says "this is what my
window shows" says it all again, with all 5,000 elements. If each of their texts is measured
again, one letter costs 15 ms, and the typing lags behind the fingers.

Kami once allowed 256 elements in a window, so nobody noticed. Now there is no such number.
This chapter explains what took its place: Kami finds out what is the same as before, and
does the expensive work only for the rest.

**Prerequisites.** You should know what a tree is, and what a rectangle that clips another
does. You need no knowledge of fonts.

**After reading this chapter you should be able to:**

- say why measuring and placing are two passes, and which of them a change needs;
- follow one letter from the key to the picture, and say which elements are touched;
- say what is kept from the last picture, and what throws it away;
- find the code and the tests that hold this.

## The problem: a new tree for each change

There are two common ways to write a user interface. In one the program changes the elements
itself: *set the text of label 7*. In the other it only has a function from its state to the
whole window, and the framework finds out what is different. The second is *declarative*. It
is easier to write, because the window cannot disagree with the state. Kami is declarative.

The price is a new tree of elements for each change. Making it is cheap, as an element is a
few hundred bytes. **Measuring** is not: to know how wide a text is, its letters are looked
up in a font one by one. So the question is how a new tree can use the work of the old one,
without ever showing something old.

## The model: two passes, and marks on the way up

Layout goes through the tree twice.

1. **Measure**, from the leaves up. Each element says which size it would like. A label
   needs its text for this, and a column needs the sizes of what is in it.
2. **Arrange**, from the root down. The root gets the window. Each element divides its place
   among its children, by the sizes they asked for.

One kind of element does not fit in this. A text that wraps cannot say how high it is before it
knows how wide it is, and it learns that only on the way down. [Texts that wrap](#texts-that-wrap)
says how it gets its height.

If an element changes, the size of everything around it may change, and nothing else. So it
is enough to mark the element and all that it is in as *stale*. Measuring enters only what
is stale.

Arranging can skip a branch for another reason: if it gets the same place as before and
nothing in it is stale, all places in it are the same.

```mermaid
flowchart TD
    W["window"]:::stale --> C["column"]:::stale
    C --> F["field"]
    C --> S["scroll area"]:::stale
    S --> L0["label that repeats"]:::stale
    S --> L1["label 1"]
    S --> B1["button 1"]
    S --> M["… 4,998 more"]
    classDef stale stroke-width:4px
```

**Figure 1. One changed label.** The thick boxes are stale: the label and what it is in.
Only their sizes are worked out again. The others are asked for the size they already have.

## Sumi's design

An element is a `Node` in a `Tree` (`user-std/sumi-ui/src/lib.rs`). It has a `State`:

| State | Meaning |
| --- | --- |
| `Stale` | It or something in it changed. Its size is not known |
| `Measured` | Its size is right, its place may not be |
| `Placed` | Both are right |
| `Hidden` | It is not shown, and has no place |

### What is kept

- **In each element:** its state, the size it asked for, its place, the part of it that is
  not clipped, and for a scroll area how far its content goes beyond it.
- **In `Texts`** (`texts.rs`), for the window: the size of each text in it, and the drawn
  letters (*glyphs*) of each text that the last picture showed. Letters take much more
  memory than a size, so they are kept only for what is in view. Of each `Paragraph` it also has
  where its lines begin and end, for the last two widths.

The element and `Texts` share one copy of each text. So when nobody but `Texts` holds a
text, no element shows it any more. `prune` drops those after each layout and each picture.
A window that shows a clock does not collect yesterday's minutes.

All of this holds for one font size and one scale of the screen. If either changes, `Texts`
starts empty. If the size, the scale, the space between elements or the direction of writing
changes (`Basis`), every element is stale.

A password gets into `Texts` only as a row of bullets
(`a_password_is_never_kept_as_a_text`).

### How a new tree uses the old one

`Tree::adopt` compares each element with the one of the same id in the old tree.
`Node::same` looks at everything that `measure` and `arrange` read: the kind, the text, the
rows, the children, the padding, how far it is scrolled, and more. If all of it is equal,
the element takes the state, the size and the place of the old one. If not, everything it is
in becomes stale.

This needs ids that stay. Kami gives an element the id of the old one if it is at the same
path: the same parent, and the same `.key(...)` or, without a key, the same place among the
children. With `.key_in_window(...)` the parent does not count: the path in `Controls::paths` has 0 in its
place, and no element has the id 0 (`Controls::add`). The kind has to be the
same too, and a field has to be bound to the same state.

The rule that keeps this right is short: **what layout reads, `same` compares.** The test
`what_is_kept_never_shows_something_old` holds it. It makes 3,000 random changes, and
compares each result with a tree that keeps nothing: places, pixels, texts, and what a press
at a random point would hit.

### The order of an update

`Scene::update` does this if a state changed:

```mermaid
flowchart TD
    A["build all views from the state"] --> B["make a new tree, with the old ids"]
    B --> C["retain_controls: focus, scroll positions,<br/>carets, a held handle, a press"]
    C --> T["a row that the app has newly selected<br/>in a table: into view,<br/>with the rows beside it"]
    T --> D["the dragged places of splits"]
    D --> E["adopt: sizes and places"]
    E --> F["retain_secret: typed passwords"]
    F --> M["open_dialog: which dialog has the input,<br/>the focus back from one that is gone"]
    M --> G["layout: measure, then arrange"]
    G --> K["keep_revealed: what had the focus and<br/>was in view stays in view, layout again"]
    K --> H["autofocus, or the first element of a dialog:<br/>scroll it into view, layout again"]
    H --> I["the new tree replaces the old"]
```

**Figure 2. An update after a change.** Scroll positions come before `adopt`, because `same`
compares them. The other way round, an element would keep a place from before the scrolling.

**What had the focus stays in view** (`Tree::keep_revealed`) if the window has another size, scale or
letters, or if the element is in another parent. This is only so if all that `reveal` would show of it
was in view before, or filled the view (`Tree::is_revealed`). Whoever has scrolled away from it reads
something else. An area that follows its end and is there is left alone
(`a_new_size_only_moves_what_the_person_had_in_view`,
`new_letters_only_move_what_the_person_had_in_view`,
`an_area_that_follows_its_end_stays_there_in_another_size`). What gets the focus by `autofocus` is
always scrolled into view (`Controls::give_focus`).

If a table lost rows that were selected, all of this happens again, at most 8 times, as the app may
show what is selected. [Rows that go](rows-and-clicks.md#rows-that-go) says why.

If no state changed, there is no new tree. The layout is still done, as something may have scrolled, and it
returns at once if nothing did. Two steps of the figure follow it here too. What had the focus stays in view
if the size or the letters changed. And if nothing has the focus any more, as when an area shows all it has
and takes none, the element with `autofocus` gets it, or before that [the password for which the person
types](rows-and-clicks.md#the-text-of-a-key)
(`what_is_typed_has_a_place_to_go_when_an_area_stops_scrolling`).

After both ways `Scene::update` tells the element that got the focus [if the person has not put it
there](rows-and-clicks.md#a-press-only-for-what-was-seen). If the handler changes a state, the update begins
anew, at most 8 times in all.

If any step fails, the old tree stays.

### Large contents

A window has at most 16,384 pixels on each side, and one element without children asks for at most
that size too. What is *in* a scroll area can be far larger: 5,000 rows of 25 pixels are
125,000. So a container's content may have up to 2³⁰ pixels (`MAX_CONTENT`), and so may the lines of
a `Paragraph`. Places are
added up in 64 bits and then brought into the range of 32, so that no sum can overflow
(`huge_contents_do_not_overflow`).

One limit is left for the shape of the tree: 64 levels (`MAX_DEPTH`). Measuring, arranging
and painting call themselves for each level, and a deeper tree could use up the stack. One
level is a column that Kami puts around everything, so an app has 63.

### Texts from outside

A label, or a row of a list, can be the name of a file or of a customer, and hold anything.
`one_line` in `texts.rs` makes a text of it that can be drawn on one line, when the element gets
it. Control characters and marks for the direction of text become `�`. Of more than 1,024 bytes
the end is left out, with `…` in its place. Measuring, painting and describing all use that text.

A field keeps its text whole (`Field` in `edit.rs`), as what it holds goes back to the app. Only
`Field::display` makes the text that is drawn: the same characters become `�`, and of more than
4,096 bytes *as drawn* the end is left out, with `…` in its place. Such a field refuses each change
(`Field::apply`), and Kami makes it read-only (`Tree::is_cut`, asked in `Controls::add`). Without
that, the app could get back a text that nobody saw whole. For the caret the `…` is one letter, and
stands for all the rest (`Field::stops`). So a selection to the end has the whole rest.

**A field is not as wide as a wide window.** Long lines are hard to read, so it shows at most 60 letters
(`LETTERS` in `layout.rs`), counted in the mono font that it is drawn in. If the app gave it `grow`, it
gets all of its place. `arrange` cuts the width only when it places the field. The column that it stands
in stays as wide as it was, and so does the place of what is beside it
(`a_field_is_no_wider_than_a_line_that_is_easy_to_read`, `what_is_beside_a_field_stays_where_it_is`).

**Labels in a field** (`chips.rs`) stand in lines from its start, each as wide as its words, and the text
comes behind the last one. It gets a line of its own if less than 60 pixels are left there. So where they
stand follows from the labels and the width alone, and typing moves none (`typing_does_not_move_the_labels`).
The height follows from the width, as with a `Paragraph`: `Tree::height` asks `Tree::chips_height` in the
second step. It asks for at most three lines. If a field gets less than its lines need, it has a bar inside
its edge and scrolls by whole lines. Its end is in view at first, as the text is there. A field without
labels goes none of these ways (`a_field_without_labels_is_as_ever`).

**A checkbox or a radio button is hardly higher than its label.** It has one point above and below for the
line of its focus (`ABOVE_CHOICE` in `layout.rs`), where a button has four. So choices in a column stand
close together (`choices_in_a_column_stand_close`).

A list that may grow asks for the width of its longest row, but for no more than four times the
height of a line. Then it gets its share of what is left. Otherwise one long name would push away
what is beside the list (`a_long_row_takes_no_room_from_what_is_beside_its_list`). A list with
`.grow(0)` asks for its longest row.

A `Paragraph` keeps its text whole too (`Node::text`). The same characters show as `�` when a line is
drawn, but a line break ends the line. Of more than 256 KiB the end is not drawn, and a line `…` stands
for it (`LIMIT` in `flow.rs`). The text is cut between two letters.

### Texts that wrap

A `Paragraph` is as wide as its place and as high as its lines. `sumi_gfx::text::wrap` finds the
lines, and goes on from letter to letter by the same code as `layout`, which the painter uses. So a
line is as wide in the picture as it was when it was broken
(`wrap_and_layout_take_a_text_for_equally_wide`).

**How wide a space is.** Each letter is drawn at the nearest whole pixel. That can move it by up to half
a pixel, which hardly shows inside a word. But at the usual size of 13 pixels a space is only about 3
pixels wide. If the letter before it moves to the right and the one behind it to the left, a third of
that is gone, and "Order 1043" nearly looks like one word. So behind a space the pen goes on at a whole
pixel, and never before the space ends as it is drawn (`Pen::step` in `text.rs`). The price is up to one
and a half pixels more for each space, as the letter before it can add half a pixel. A space in the mono
font is a cell like any other
(`a_space_is_as_wide_as_the_font_has_it_wherever_it_is`).

**Where a line ends.** `gap` in `breaks.rs` says what is between two letters without a space:

| Gap | Where | What `wrap` does |
| --- | --- | --- |
| `Word` | Between two Chinese, Japanese or Korean letters, but not before a closing sign or after an opening one | As at a space: the line can end there |
| `Hyphen` | After a hyphen between two letters or digits. Not after a minus sign, as in `-5` or `1e-5`, and not after the first hyphens of `--boots` | The line can end there, unless the word is an address |
| `Address` | After `/`, `?`, `&`, `=` or `.` inside a word. Not after a point between two digits, as in `3.14` | The word is taken for an address or a path. The line can end there or at a hyphen, but only if all of the word has no room on a line of its own |
| `Closed` | Anywhere else | The line ends there only if a word is wider than a line and has no better place. So does a line of more than 8,192 bytes |

If a word does not fit, the last good place in it that does is taken. If there is none, the whole word
goes to the next line. `gap` sees only what stands in the same line. Otherwise a text that grows could
not go on from the start of a line.

The rule for an address has a price: **in less width a text can have fewer lines.** An address that just
fits on a line gets one of its own. In a little less width it is broken, and its first part stands behind
the words before it. [Scrolling](#scrolling) has to allow for that.

**Its height in two steps.** Measuring wraps nothing. It gives a paragraph the height of one line and a
small width, and marks it and all that holds it (`wraps`). When `arrange` knows the width of a marked
child, it asks for its height (`Tree::height`), which goes down through marked elements only. For a
window without a paragraph nothing is different. A `Scroll` does not pass the mark on to what is
around it, as it is as high as its place, whatever is in it.

**Its width.** Across, a marked element counts as one that may grow. So in a `Row` a paragraph, or a
column with one, takes what the others leave. In a container with one column it gets the width of the
container, and not that of the widest child. Otherwise a long `Text` above it would push its lines out
of the window (`a_wide_text_above_it_does_not_make_it_wider`).

**A text that grows.** An answer comes in pieces, and what stands above its end stays as it is. So if
the new text begins with the old one, only the last four lines are wrapped again (`OPEN_LINES`). Why
four? Take a path such as `a/bbbbbb/cc` with one very wide letter at its end, which makes it too long for
a line of its own. So its first part stands behind the word before it, and `bbbbbb/`, `cc` and the wide
letter have a line each. Now a mark comes that no font has. It joins the last letter, and both become a
narrow `�`. The path has room on a line of its own, and all four lines change
(`a_text_can_come_in_any_pieces`). It is never more: without its last letter such a path has room on one
line. So after the line where it begins there is at most one more break in it before that letter.

The text can also change further up. Then the lines before the first other byte stay, less eight: the old
text and the new one are both taken for one that ended there and grew (`Flow::unchanged`).

**Selecting changes no size.** The places of the letters come from the lines that are there already. A
move of the pointer or a key looks up the letters of the lines in view, and of the line where the
selection ends, and draws the picture with other lines marked. The size and the place of the paragraph
stay (`selecting_costs_no_layout`). Only a drag or a key that scrolls works out places again, as any
scrolling does.

**Only whole lines are drawn.** Half a line at the edge cannot be read, and looks like a fault. So
`Tree::lines_in_view` leaves out a line that is only partly in view, and its place stays empty
(`no_line_is_cut_in_half`). There is one exception: if no text in the same scroll area has a whole line with
letters in view, nothing would be left, so then the cut lines are drawn. That happens in an area that is
lower than two lines, or of which the window shows only a strip. The painter asks this function which lines
to draw, and so do [the description](describing-windows.md#out-of-sight) and whoever looks for a line under
the pointer.

**Nobody scrolls past a line without seeing it.** A line that is left out at the bottom has to be whole after
the next step. Its height does not follow from the usual line, as there are large letters and code. So
`Tree::no_line_passed` looks at the places: a turn of the wheel, an arrow key or a page goes at most so far that
the first line that was not whole comes to the edge (`every_line_is_whole_somewhere_on_the_way`). This holds
for each input, however many lines it asks for, in every height that has room for the line. Two inputs that
come before one picture count as two places, and the first is not seen. Two things follow from it, and there is one exception:

- **An area in another one** that shows too little of itself for a line waits. The area around it moves first
  (`Tree::is_strip`).
- **The handle of a bar** touches an end only if the view is there. Otherwise there would be no place beside
  it to press for the last lines of a long text.
- **A drag of the handle** is the exception. One pixel of the bar can stand for more than the view has.

### Code and lists

A `Paragraph::rich` has spans, each with a `Style`: `Code`, `Block` or `Item`. An app gets them from
outside, as when a model writes an answer. So they can be wrong in any way, and the text can come a letter at
a time. It must stay cheap, and it must never fail.

**From spans to parts.** `Parts::new` in `rich.rs` goes once through the text and the spans together. It
leaves out what does not fit, and gives two flat lists: *runs*, each with its face and the innermost item
that it is in, and *items*. Nothing after that knows that spans can lie in each other. A nesting of any depth
costs no stack, and finding a place is a binary search.

**Two faces in a line.** `Mixed` in `text.rs` sets one line in the font of the window and the mono font. It
is the same `Pen` as for plain text, which now can take up its other face, and does so at a whole pixel.
So a line is as wide in the picture as it was when it was broken here too
(`a_line_in_two_faces_is_as_wide_as_it_was_wrapped`). All lines of such a text have one height and one
baseline, enough for both faces, also those without code. Nothing moves when the first code of an answer
comes, and the lines in view are still found by a division.

**Where a line begins.** Each line keeps its indent next to its bytes (`Row` in `flow.rs`). In an item it is
where the first word stands, so it depends on the width of what is before that word. That is measured once
for each item, as its lines and those of the items in it can ask for it in turn. It is at most half of
the width, or a deep list would have no room for its words. Code in a block stands 4 points in from the side
of its ground, keeps its spaces, and breaks at any letter.

**What is drawn and not in the text.** The sign `- ` and the ground of a block belong to the painter alone.
A selection, a copy and a description work with bytes of the text, and the sign has none
(`a_copy_across_styles_is_the_plain_text`). A tab shows as a space in such a text. That changes only
what is drawn, too.

**Growing with styles.** A new piece of an answer gives a new list of spans. So `Parts::alike` finds the
first place where the old and the new parts differ. If that is not before the old end, only the last four
lines are wrapped again, as in a plain text. A span that is still open, and grows with the text, makes no
difference (`a_growing_text_looks_like_a_new_one`).

In a window for a language that is written from right to left, a line with a block still starts at the left.
Code goes from left to right in every language, and its spaces say something only at that side.

**Larger letters.** `.large()` takes `Theme::reading_size`, 18 pixels, and a line of 1.55 times that. The
letters stand in its middle. The size moves with the setting for the size of the letters, and the mono font
gets as many pixels more.

### Scrolling

Scrolling changes no size. So only places are worked out again, which is a few additions for
each child of the area.

While it places its children, a container notes the first and the last one in view
(`in_view`). Painting and looking for what is under the pointer go through these only. A
list does not even have elements for its rows: it knows the height of a line, and so which
rows are in view.

The bar takes its room from the area only if the content does not fit. Whether it does is
known only after the children are measured, so `arrange` decides it.

A text that wraps makes this harder: the bar makes the area narrower, and the text gets higher. If a
layout first tried without a bar, then with one, the answer could depend on where it began. So for an
area with a paragraph the width *beside* a bar decides. If all fits there, there is no bar. If it does
not, there is one, and the long text was wrapped only once
(`a_bar_is_there_exactly_if_something_does_not_fit`). What fits beside a bar nearly always fits without
one too. Only an address can make it higher there. Then the content keeps the smaller width, and the
room for a bar stays empty (`an_address_makes_no_bar_come_and_go`).

**An area that follows its end** (`Node::follow_end`) has one more thing to remember: whether its end
was in view (`at_end`). Whatever moves the view sets it: the wheel, a key, the bar, or an element that
is scrolled into view. `arrange` reads it. If the end was in view, the area goes to its new end, and
otherwise it stays. Only `keep_revealed` does not move an area that is at its end, as more is to come
there. Then it sets `at_end` anew, as the end can also come into view because the window got larger or
the content shorter. A new area starts with `at_end` set. So its first picture shows the end, or the
start if all fits. The next tree gets it with the scroll position, and `same` compares it
(`an_area_follows_exactly_while_its_end_is_in_view`).

While a person holds the handle of such a bar, new content makes the handle shorter and moves it. The
next small move of the hand would then take the view away. So `arrange` moves the point where the handle
is held along with it (`a_held_handle_stays_under_the_pointer`).

Several keys and clicks can come before the next picture. Before each of them `Scene::renew` does
an update: all of Figure 2 if a state changed, and otherwise the layout. Only typing in a field
goes on without one. So the places in the tree can be newer than what the person sees. The next
chapter says [what a click is for](rows-and-clicks.md#several-inputs-before-the-next-picture)
then, and how a table reads its rows.

## A worked example

The window of Figure 1 has a field, and below it a scroll area with one label that repeats
the field and 5,000 labels and buttons. A person types `b` after `a`.

1. **The key.** The field takes the letter and sets the app's state to `ab`. The state marks
   the scene as dirty.
2. **The views.** Kami calls the app's function. It returns some 5,000 views, all new.
   `Controls::add` makes the elements, and each gets the id it had.
3. **`adopt`.** All are the same but one: the label had `a` and has `ab`. It is stale, and
   so are the scroll area, the app's column and the column around everything. The field is
   the same, because its text does not count for its size.
4. **Measure** enters these four. The size of `ab` is not known, so it is measured: the
   first text. The area adds up 5,001 sizes that it already has.
5. **Arrange** starts at the root. The four are placed. For every other child of the area
   the place comes out the same, so it returns at once.
6. **Paint** draws what is in view. The field shows `ab` in the font for typed text, which
   is another font than the label's. It is the second text that was not known.
7. After the picture nobody holds the text `a` any more, and it is forgotten in both fonts.

`Scene::take_work` counts this: `Work { measured: 2, arranged: 4 }`. The number does not
depend on how many elements there are. In the old way it was all of them, 5,005 places and
as many texts.

What does depend on it is step 2 and the comparison in step 3. That is most of what a key
press costs now.

## Failure

- **An error in the views.** Two children with the same key, two rows with the same id, or too many
  levels: `update` returns an error, the old tree stays, and `App::run` ends with it. A window
  beside the main one is only closed. The text of a label, a row or a field never does this
  (`a_text_from_outside_never_ends_the_app`, `a_field_keeps_what_it_cannot_show`).
- **A window with no room.** An element that gets no room has an empty place. It is not
  drawn and cannot be pressed.
- **A forgotten comparison.** If somebody adds a field to `Node` that layout reads, and not
  to `same`, the window can show something old. The random test finds this only if its
  changes include the new field.
- **No memory.** Nothing limits the elements but the app's own memory. The desktop gives an
  app 22 MiB. If it has no more, the app ends, and no other one is touched.

## What it guarantees

| Rule | Held by | Checked by |
| --- | --- | --- |
| A window never shows a size or place from before | `Node::same`, `Tree::stale`, the order in `Scene::update` | `what_is_kept_never_shows_something_old`, `a_moved_branch_is_arranged_again` |
| A paragraph is as high as its lines, in whatever it stands | `Tree::height`, `Tree::fit_rows` | `it_wraps_in_every_container`, `a_narrower_window_makes_it_higher` |
| There is a bar exactly if something does not fit | `Tree::arrange` | `a_bar_is_there_exactly_if_something_does_not_fit`, `an_address_makes_no_bar_come_and_go` |
| More text at the end wraps only the end again | `Flow::new` | `more_text_wraps_only_the_last_line`, `an_answer_that_grows_costs_only_its_end` |
| A changed style or an earlier change shows as in a new window | `Flow::unchanged`, `Parts::alike` | `a_growing_text_looks_like_a_new_one`, `new_spans_over_the_same_text_are_shown` |
| No span, true or not, stops the window or hides a letter | `Parts::new` | `every_letter_is_what_its_spans_say`, `spans_that_do_not_fit_are_ignored`, `no_text_takes_long` |
| No line of a paragraph is cut in half, unless no text around it has a whole one in view | `Tree::lines_in_view` | `no_line_is_cut_in_half` |
| By keys, the wheel or a press beside the handle nobody passes a line that is never whole, if the view has room for it. Two inputs that come before one picture count as two places, and the first is not seen | `Tree::no_line_passed` | `every_line_is_whole_somewhere_on_the_way`, `every_line_of_mixed_texts_is_whole_somewhere_on_the_way`, `every_line_around_and_in_an_inner_area_is_whole_somewhere_on_the_way` |
| No letter is cut, and a word is broken only at a good place if there is one | `gap`, `Pen::first_line` | `each_line_fits_and_nothing_is_left_out`, `a_letter_is_never_cut` |
| An area that follows its end shows it, until the person scrolls up | `Tree::arrange`, `Tree::scroll_to` | `an_area_follows_exactly_while_its_end_is_in_view`, `who_scrolled_up_stays_there_until_the_end_is_in_view` |
| Between the same two letters a space is equally wide wherever it stands, and never narrower than the font has it | `Pen::step` | `a_space_is_as_wide_as_the_font_has_it_wherever_it_is` |
| A field without `grow` is no wider than 60 letters, unless it asks for more itself | `Tree::arrange` | `a_field_is_no_wider_than_a_line_that_is_easy_to_read` |
| Labels in a field lie on nothing, and are in view only as far as the field shows them | `Tree::arrange_chips` | `labels_never_lie_on_each_other`, `twenty_labels_scroll`, `a_label_out_of_view_stops_the_question` |
| Any text can be shown in lines | `clean_lines` | `control_characters_do_not_close_the_window`, `a_text_over_the_limit_ends_in_a_line_of_dots` |
| A text that is known is not measured again | `Texts::size` | `an_equal_tree_measures_nothing`, `a_resize_of_the_window_measures_nothing`, `one_key_measures_only_the_changed_text` |
| Another font size or scale measures all again | `Texts::style`, `Basis` | `a_new_theme_or_scale_measures_again` |
| Texts that are gone take no memory | `Texts::prune` | `texts_that_went_away_are_dropped` |
| Selecting in a paragraph measures and places nothing, unless it scrolls | `Tree::drag_text`, `Tree::select_by` | `selecting_costs_no_layout` |
| What is out of view is not looked at for a press or a picture | `in_view` | `many_children_of_one_area_are_not_looked_at` |
| A label or a row from outside can always be shown | `one_line` | `every_text_on_one_line_can_be_shown`, `a_text_from_outside_never_ends_the_app` |
| A field takes every text, and nobody changes one that it cannot show whole | `Field::apply`, `Field::display`, `Tree::is_cut` | `a_field_takes_every_text_and_changes_none`, `a_field_keeps_what_it_cannot_show`, `the_rest_of_a_cut_text_is_selected_as_one_letter` |
| A password is not kept as a text | `Field::display` | `a_password_is_never_kept_as_a_text` |

It does not guarantee a time. An app can build its views as slowly as it likes.

## Costs

**Derived.** With *n* elements, a change of one costs *n* views and *n* comparisons, one
measured text, and one place for each level around it. A scroll costs one place for each
child of the area, and no text.

A new text in a paragraph costs all of its lines, more text at its end the last four and the new
ones, and a scroll none. Selecting in it costs none either. When its text changes, the bytes up to the
end of what is selected are compared. An address that is not at the start of its line is measured once
more, but never further than one line.

**Measured.** The example `keypress` draws a window of 640 × 480 into memory. It also measures
tables, see [rows and clicks](rows-and-clicks.md#costs), and a long text. It takes 200
steps, and gives the median, the largest amount of memory in use, and the work of the last
step. A step is one letter or one line of scrolling, with the update and the picture.

```sh
cargo run --release --manifest-path user-std/Cargo.toml -p kami --example keypress
```

This is what the change brought. The build from before it, which measured everything, and
the build after it ran in turn, three times each. The table has the middle one of the three
medians.

| | Before | After | Texts measured | Elements placed |
| --- | --- | --- | --- | --- |
| 200 elements, a key press | 657 µs | 149 µs | all → 1 | 204 → 0 |
| 200 elements, a scroll | 514 µs | 57 µs | all → 0 | 202 → 202 |
| 5,000 elements, a key press | 14.8 ms | 3.6 ms | all → 2 | 5,005 → 4 |
| 5,000 elements, a scroll | 12.6 ms | 0.56 ms | all → 0 | 5,002 → 5,002 |

Opening a window did not get faster, as nothing is known yet: about 0.5 ms for 200 elements
and 15 ms for 5,000.

Measured on 24 December 2026, again as the middle of three. The times are from before Kami had a
`Paragraph`. The memory (25 December) and the work are of the code that this page describes, as they do not depend on
what else the Mac does:

| | Median | Most memory | Work |
| --- | --- | --- | --- |
| 200 elements, a key press | 146 µs | 1,016 KiB | 1 text, 0 places |
| 200 elements, a scroll | 57 µs | 562 KiB | 0 texts, 203 places |
| 5,000 elements, a key press | 3.27 ms | 24,809 KiB | 2 texts, 4 places |
| 5,000 elements, a scroll | 0.43 ms | 14,653 KiB | 0 texts, 5,003 places |

A `Paragraph` in a `Scroll`, with a field below it, on the same day as the middle of three. This is from
before a line could end anywhere but at a space:

| | 4 KiB of words | 256 KiB of words | 256 KiB without a space | 256 KiB of `�` |
| --- | --- | --- | --- | --- |
| A scroll | 0.47 ms | 0.46 ms | 0.56 ms | 0.61 ms |
| A key press in the field | 0.48 ms | 0.62 ms | 0.67 ms | 0.60 ms |
| A word more at the end | 0.48 ms | 0.49 ms | 0.70 ms | 0.62 ms |
| All of the text new | 0.55 ms | 4.5 ms | 4.7 ms | 6.5 ms |
| Most memory | 0.1 MiB | 1.1 MiB | 1.1 MiB | 2.0 MiB |

The Mac was busy, and the three runs differ by up to three quarters. So small differences in this table
mean nothing. What it shows is that only a text that is all new depends on its length.

The code that this page describes ran in turn with the one from before, three times each, with 256 KiB
and a load of 22 to 25. So only the comparison counts. A scroll, a key press and a word more took as long
as before, also with the end in view. A text that was all new took as long as before if it had words or
no space, about a fifth longer in Chinese, and twice as long if it had only web addresses. The most
memory was the same within 2 KiB, and 15 KiB more in an area that follows its end.

Selecting in 256 KiB, on 25 December 2026, the best of three medians with a load of 14 to 17. So these
times and those above cannot be compared:

| | Text with line breaks | One line without any | Lines measured |
| --- | --- | --- | --- |
| A move of a drag | 0.30 ms | 0.59 ms | 0 |
| A drag out of the view | 0.35 ms | 0.51 ms | 0 |
| **Shift** and **Down** | 0.33 ms | 0.49 ms | 0 |
| A word more at the end, all selected | 0.36 ms | 0.54 ms | 4 |

A text with code and lists, on the same day, the best of three medians. The load was 15 to 44, so compare
only within this table. The plain text has its lines at other places and fills more of the window, so its
picture costs more:

| | Plain, 256 KiB | With code and lists, 4 KiB | With code and lists, 256 KiB | Lines measured |
| --- | --- | --- | --- | --- |
| A scroll | 0.52 ms | 0.20 ms | 0.20 ms | 0 |
| A move of a drag | 0.54 ms | 0.23 ms | 0.21 ms | 0 |
| A word more at the end | 0.57 ms | 0.25 ms | 0.42 ms | 4 |
| All of the text new | 7.7 ms | 0.34 ms | 8.7 ms | all |
| Most memory | 1.2 MiB | 0.1 MiB | 3.0 MiB | |

A word more costs 0.17 ms more in 256 KiB than in 4 KiB. That is going through the text and its 7,300
spans, and comparing the parts. Plain texts took as long as with the code from before, in turn with it. They
take 8 bytes more for each line.

- All of it ran on an Apple M5 Max with other programs busy (a load of 6 to 12), as a
  program of the host. **There is no measurement in a guest.**
- The memory does not include the pixels.
- `measured` counts texts whose size was not known, and lines that were wrapped. The letters of a known text that comes
  into view are looked up too, and are not counted.
- The memory of a key press is high because the old and the new views and trees are there at
  the same time.

## Alternatives considered

- **Keep a limit, only a larger one.** Any number would be wrong for some app, and every app
  would have to handle the refusal. The memory of the app is a limit already.
- **Only make elements for what is in view.** Lists do this for their rows, which are all
  equally high. For any mix of elements the height of what is out of view must be known, or
  the bar jumps. So a scroll area has all its elements.
- **Compare the views and not the elements.** That could save step 2 of the example too. But
  views hold functions, and two functions cannot be compared.
- **Keep the letters of all texts.** Scrolling would be a little faster, and 5,000 texts
  would keep their letters in memory.

## Summary

In the example, one letter touched four elements of 5,000, and two texts were measured.
Everything else was found to be the same, by comparing it. Marks go up from a change, sizes
come up, places go down, and each pass stops where nothing is different. What is left of the
cost is the app's own function, which builds the window anew.

**Implementation.** Start with `Scene::update` in `user-std/kami/src/lib.rs`. Then
`Tree::adopt` in `texts.rs`, `Tree::layout`, `measure` and `arrange` in `layout.rs`,
and `Tree::wheel` in `scrollbar.rs`, all in `user-std/sumi-ui/src/`.

**Evidence.** The host tests of `sumi-ui` and `kami`. The tests named above are in
`user-std/sumi-ui/src/tests.rs`, in the files of `tests/` beside it, and in
`user-std/kami/tests/views.rs`. A [check in a guest](../../engineering/kami/element-checks.md)
scrolls a table and a long text by keys, wheel and scroll bar.

**Further reading.**

- [Scroll, and show thousands of elements](../../developers/kami/long-windows.md), for the
  author of an app.
- [Rows and clicks](rows-and-clicks.md), for what happens while a new picture is on its way.
- [How a window describes itself](describing-windows.md), which walks the same tree.
- [The design of Kami's
  elements](../../superpowers/specs/2026-12-23-kami-elements-design.md).
