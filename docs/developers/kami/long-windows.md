---
title: Scroll, and show thousands of elements
description: Choose between a list, a scroll area and a long text, keep the place while the content changes, and know what a large window costs.
audience: developers
subsystem: kami
topic: long-windows
status: current
verified_at: "b6dcf4fc6dd4e3b9fba0e2bad595c80c05777a2f"
order: 30
sources:
  - user-std/kami/src/view.rs
  - user-std/kami/src/keys.rs
  - user-std/kami/src/lib.rs
  - user-std/kami/src/menu.rs
  - user-std/kami/src/runtime.rs
  - user-std/kami/tests/views.rs
  - user-std/kami/examples/keypress.rs
  - user-std/sumi-ui/src/lib.rs
  - user-std/sumi-ui/src/scrollbar.rs
  - user-std/sumi-ui/src/paint.rs
  - user-std/sumi-ui/src/pictures.rs
  - user-std/sumi-ui/src/layout.rs
  - user-std/sumi-ui/src/texts.rs
  - user-std/sumi-ui/src/flow.rs
  - user-std/sumi-ui/src/tests/flow.rs
  - user-std/sumi-ui/src/tests/following.rs
  - user-std/sumi-ui/src/edit.rs
  - user-std/sumi-gfx/src/text.rs
  - user-std/sumi-gfx/src/text/breaks.rs
  - user-std/appd/src/guest.rs
  - apps/Shop/src/description.rs
  - xtask/src/sdk/shop.rs
---

# Scroll, and show thousands of elements

A window can hold as many elements as fit in your app's memory. There is no count to stay
below any more. What does not fit on the screen goes in something that scrolls. This page
helps you choose what, and shows how the place on the screen stays right when the content
changes.

You need a [Kami app](../README.md#open-your-first-project) and nothing else. Scrolling has
been checked with tests on the host. A [check in a guest](../../engineering/kami/element-checks.md)
scrolls a table and a long text.

## Choose what scrolls

| You have | Use | Cost |
| --- | --- | --- |
| Many rows of one line of text, to select from | `FileTree` | One element for all rows. Only the rows in view are drawn |
| Rows with columns, to sort or to select several | [`Table`](table.md) | One element for all rows. Your app is asked for the rows in view only |
| Buttons, fields and texts together | `Scroll` | One element for each. All of them are built again at each change |
| One long text, such as a letter or an answer | [`Paragraph` in a `Scroll`](#show-a-long-text) | One element. Only the lines in view are drawn |

Start with `FileTree` if a row is one text. 5,000 rows are one element there, and at least
5,000 in a `Scroll`. A `Table` has [a page of its own](table.md). This page is about the others.

Beside something else, a `FileTree` gets its share of the room that is left, however long its
rows are. What does not fit of a row is cut off. With `.grow(0)` it is as wide as its longest row.

`Scroll::new` stacks its children like a `Column`. It scrolls only up and down. A bar
appears when the content is higher than the area, and takes 14 pixels of its width. An area
needs a height that does not come from its content, so put it where it gets the rest of the
window. A `Scroll` grows by itself.

## Example

Folders on the left, and what is in the chosen one on the right. A person can drag the line
between them:

```rust
use kami::prelude::*;

fn browser(folder: State<Vec<u64>>, share: State<u16>) -> Scene {
    Scene::new(move |_| {
        let folders = vec![(1, "Orders 2025".into()), (2, "Orders 2026".into())];
        let open = folder.get().first().copied().unwrap_or(0);
        let lines = (1..=500).map(|n| Text::new(format!("Order {open}-{n}")));
        Split::at(
            (
                FileTree::new(folders, folder.binding()).label("Folders").key(1),
                // Another folder is another content, so it gets another key and opens at the top.
                Scroll::new(lines.collect::<Vec<_>>()).label("Orders").key(100 + open),
            ),
            share.binding(),
        )
    })
}
```

This test scrolls to the end, chooses the other folder, and finds it at its top:

```rust
#[test]
fn another_folder_opens_at_the_top() {
    let folder = State::new(vec![1]);
    let mut scene = browser(folder.clone(), State::new(300));
    scene.update(480, 320, 1).unwrap();
    let shown = |scene: &mut Scene| {
        let window = kami::semantics::Surface { session: 1, generation: 1, window: 1 };
        kami::semantics::text("Shop", "Orders", &scene.describe(window).unwrap()).contents
    };
    let area = scene.id(101).unwrap();
    scene.focus(area).unwrap();
    scene.key(kami::keys::END, 0, false);
    assert!(shown(&mut scene).contains("\"Orders\", scrolled to 100%"));
    folder.set(vec![2]);
    scene.update(480, 320, 1).unwrap();
    assert!(shown(&mut scene).contains("\"Orders\", scrolled to 0%"));
}
```

`Split::new` starts with two halves and remembers where the line was dragged to. `Split::at`
gives the place to your app, in thousandths for the first part. So you can store it, or
start with 300. A split has at most two children.

## Show a long text

A `Text` is always one line. What has no room is cut off. A `Paragraph` goes on in the next line. It
is as wide as its place and as high as its lines need, so put one that can get long in a `Scroll`:

```rust
use kami::prelude::*;

fn reading(answer: State<String>) -> Scene {
    Scene::new(move |_| Scroll::new(Paragraph::new(answer.get()).label("Answer")).key(1))
}
```

An answer can come in pieces, such as from [work in a second thread](background-work.md). Add each
to the state. What is in view stays where it is, also if that is the end, as this test shows:

```rust
#[test]
fn more_text_leaves_the_place_as_it_is() {
    let answer = State::new(String::from(
        "Order 1042 is not paid.\nOrder 1043 is.\nInk is sold out.\nPaper is there.",
    ));
    let mut scene = reading(answer.clone());
    scene.update(240, 36, 1).unwrap();
    let said = |scene: &mut Scene| {
        let window = kami::semantics::Surface { session: 1, generation: 1, window: 1 };
        kami::semantics::text("Shop", "Orders", &scene.describe(window).unwrap()).contents
    };
    // The person scrolls to the end.
    scene.focus(scene.id(1).unwrap()).unwrap();
    scene.key(kami::keys::END, 0, false);
    let in_view = r#""…Ink is sold out.\u{a}Paper is there.""#;
    assert!(said(&mut scene).contains(&format!("{in_view}, 39 bytes more")));
    // The next piece arrives.
    answer.update(|text| text.push_str("\nAnd so is glue."));
    scene.update(240, 36, 1).unwrap();
    assert!(said(&mut scene).contains(&format!("{in_view}, 55 bytes more")));
}
```

If the person should see the new text come, let the area [follow its end](#follow-the-end).

- **Lines end** after a space, after the hyphen inside a word, and between Chinese, Japanese and Korean
  letters. No line starts with a sign that closes something, such as `。`, or ends with one that opens
  something, such as `「`. A minus sign stays with its number, and an option such as `--boots` in one
  piece. A line break in the text ends a line too.
- **A web address or a path** gets a line of its own if it has room there. A longer one goes on in the
  next line after `/`, `?`, `&`, `=`, `.` or a hyphen. Kami takes any word with one of the first five
  signs inside for one, so `and/or` too. A point between two digits, as in `3.14`, does not count.
- **Only whole lines are shown.** If the last one in view has too little room, its place stays empty until
  the person scrolls. Only if the area has no whole line in view, as when it is lower than two lines, the
  parts of lines show.
- **No line is skipped.** The arrow keys, **Page Down** and the wheel go no further at once than to the first
  line that was not whole. So in a low area they take smaller steps. Only a drag of the handle can jump
  over some in a very long text.
- **Any other word** is broken inside only if it is wider than a whole line.
- **In a `Row`** a `Paragraph` takes the width that the others leave, without `.grow(...)`, and so does a
  `Column` that holds one. **Below something wider**, such as a long `Text`, it still keeps to the
  width of its container.
- **The text may come from outside.** Control characters and marks for the direction of text show as
  `�`, and so does a tab, unless the text [has code or is large](text-and-fields.md#show-code-and-lists).
  Of more than 256 KiB the end is left out, with a line `…` in its place.
- **Code, lists and larger letters** are for `Paragraph::rich` and `.large()`. See [Show code and
  lists](text-and-fields.md#show-code-and-lists).
- **A person can [select and copy](text-and-fields.md) text in it**, but not change it. A click gives it
  the focus. **Tab** stops at it only if it is longer than its view.
- **An assistant gets [the lines in view](describing-your-window.md#a-text-that-is-not-all-in-view)**,
  and not the rest. The `.label(...)` is its name for a reader, and is not shown.
- **Text that is added at the end is cheap.** Only the last lines are worked out again. If the text is
  long, keep it as an `Rc<str>` in your state. Then it is not copied each time the window is built.

The page Description of the [Print Shop](../../../apps/Shop/README.md) is a `Paragraph` in a `Scroll`.
Its margin is a `.padding(6)` on the `Paragraph`, so the bar stays at the side of the window.
[`elements-check`](../../engineering/kami/element-checks.md) scrolls it in a guest.

## Follow the end

In a conversation, or a log, people want to see what comes last. `.follow_end(true)` is for that:

```rust
use kami::prelude::*;

fn conversation(answer: State<String>) -> Scene {
    Scene::new(move |_| {
        let text = Paragraph::new(answer.get()).label("Answer");
        Scroll::new(text).follow_end(true).key(1)
    })
}
```

- The area first shows its end, or its start if all of it fits.
- As long as the end is in view, it stays in view: when more comes, when the window gets another size
  and when you build the window anew. That is so also if something further up has the focus.
- **If the person scrolls up, nothing moves any more.** They can read in peace. As soon as the end is in
  view again, the area goes on following it, whether they got there by the wheel, the bar or a key.

This test shows it:

```rust
#[test]
fn an_answer_follows_until_the_person_scrolls_up() {
    let answer = State::new(String::from("Order 1040"));
    let mut scene = conversation(answer.clone());
    // Another line comes. Returns whether it is in view.
    let mut next = 1041;
    let mut comes = |scene: &mut Scene| {
        answer.update(|text| text.push_str(&format!("\nOrder {next}")));
        next += 1;
        scene.update(240, 60, 1).unwrap();
        let window = kami::semantics::Surface { session: 1, generation: 1, window: 1 };
        let said = kami::semantics::text("Shop", "Orders", &scene.describe(window).unwrap());
        said.contents.contains(&format!("Order {}", next - 1))
    };
    for _ in 0..20 {
        assert!(comes(&mut scene));
    }
    scene.wheel(20, 20, -1).unwrap();
    assert!(!comes(&mut scene));
    assert!(!comes(&mut scene));
    scene.focus(scene.id(1).unwrap()).unwrap();
    scene.key(kami::keys::END, 0, false);
    assert!(comes(&mut scene));
}
```

It works for a `Scroll` with any content, and does nothing for other views. What is above the new text
moves up while it comes. So put a button that a person needs meanwhile, such as "Stop", beside the area
and not in it.

## Keep the place

Kami matches the new views with the old ones by their place, or by `.key(...)` if they have
one. An area keeps its position as long as it is the same one.

**In a `Scroll`** the position is a number of pixels, not a row.

- Rows added at the end do not move what is in view, unless the area [follows its
  end](#follow-the-end). Rows added at the start push it down.
- It stays even if all children are other ones. So give an area with other content another
  key, as above.
- If the window gets another width, a `Paragraph` has its lines elsewhere. So another line can be at
  the top then.

**In a `FileTree`** the ids of the rows decide.

One rule goes before the others: if the row that a person chose last was in view and would not
be any more, the list moves until it is. This ends when the person turns the wheel or opens the
menu of a row with the right button. It starts again with the next click on a row or arrow key.

- Give a row the same id as long as it stands for the same thing, also when you read the
  rows again. Then the first row in view that is still there stays in its place, also if
  others come or go above it.
- At the very top the list stays at the top, so that a new first row shows.
- If you sort the rows, the list goes with the first row that was in view to its new place.
- If all ids are new, the list starts at the top. So give another folder ids that the old one
  does not have. Otherwise the list can go to where a common row is now.
- Do not show an empty list while you read the rows again. It loses its place. Keep the old
  rows until the new ones are there.
- A row that your app selects is highlighted, but not scrolled into view.

If the label of the list can change while it is in the window, give the list a `.key(...)`. Without
one, if the first click changes the label, a second one that comes before Kami has updated the
window is lost. And if `.on_point(...)`, your own handler for a press, changes the label, a click
selects nothing.

## What people can do

You need no code for any of this.

| Input | What happens |
| --- | --- |
| Wheel | Moves what is under the pointer: three lines for one turn, or fewer in a [low area](#show-a-long-text), or three rows of a list. If that is at its end, the area around it moves |
| Click on a row of a list | Selects the row that was on the screen there when the button went down, also if the rows change before it comes up. If that row is gone, or you let go somewhere else than on it or where it was, no row is selected |
| Drag the handle of the bar | Moves the content with it. Pulled beyond the end of the bar, it goes to the very end of the content |
| Press beside the handle | Moves one page |
| **Page Up**, **Page Down** | Move the area around the focus by a page, from any element but a table |
| **Up**, **Down**, **Home**, **End** | Scroll too, unless the focus is in a field, a list or a table |
| **Tab** | Goes to the area itself, if it has a bar, and then to what is in it. That can be a long `Paragraph` |
| **Left**, **Right**, **Home**, **End** with the focus on the line of a split | Move the line |

Three more cases in which a click on a row selects nothing:

- The list has moved away from under the pointer, as in an area that [follows its
  end](#follow-the-end) while more comes. A row counts also where it was, but the pointer has to be on
  the list still.
- Only the size of the window changed between the press and the release. That cancels any click.
- The desktop dropped a picture, as it can when the window gets another size. Until the next one
  is on the screen, Kami does not know which of the two the person sees. So a click counts only
  where both have the same row.

What gets the focus by **Tab**, by `autofocus` or by `Scene::focus` is scrolled into view.
So is a field when somebody types in it. When the window or its letters get another size, what has the focus
stays in view, if all of it was in view before or it filled the view. If the person has scrolled away
from it, nothing moves.

In a list the arrow keys select the row above or
below, and only that one. They go on from the row that the person chose last. If that is not
selected any more, they go on from the first selected row, and if none is selected, from the chosen
one after all. The row they reach is scrolled into view.

A view with `.on_key(...)` gets the keys first. Return `false` for those you do not use, so
that scrolling still works. If your handler changes the window and returns `false`, the key is for the
rows that are left. If the element is gone or has lost the focus, the key does nothing more, except as
a shortcut with **Ctrl**. Several clicks and keys can come before the next picture. [What a
click or a key is for](clicks-and-keys.md) says what your handlers get then.

## Limits that remain

| What | Limit |
| --- | --- |
| Views in each other | 63 |
| The id of a row of a `FileTree` | Not 0, and no other row has it |
| A `.key(...)` | No other child of the same parent has it |
| The text of a field | 4096 bytes are shown |
| A label, a `Text`, or a row of a `FileTree` | 1024 bytes are shown |
| The text of a `Paragraph` | 256 KiB are shown |
| The title of the window | 128 bytes |

Beyond one of the first three `Scene::update` returns an error. On the desktop `App::run`
then returns it too, so your app ends. A window beside the main one is only closed.

**A label or a row can have any text**, such as the name of a file. Of a longer one Kami shows
the beginning with `…`. Control characters and marks for the direction of text show as `�`.

**A field can have any text too.** It keeps the text that your app gave it, and only shows it in
another way:

- It shows `�` for control characters, such as a line break or a tab, and for marks for the
  direction of text. The person can edit such a text. The odd characters stay in it unless they are
  deleted.
- Of a text that is too long it shows the beginning with `…`. What counts is what is shown: a line
  break is one byte, but its `�` is three.
- **A field that shows `…` is read-only**, as nobody can see what they would change. When your app
  gives it a shorter text, it works again.

What people type or paste does not make a text too long, as the field refuses that. It refuses
control characters too, except the line breaks of a paste if the field [makes one line of
it](text-and-fields.md#take-a-paste-of-several-lines). But if the field has `.on_text(...)`, your
handler gets what is typed or pasted, also with a line break in it, and decides itself. If it makes
the text too long, the field becomes read-only, and only your app can make the text shorter again.

**Copy gives the text itself**, not what is shown. The `…` counts as one letter and stands for all
the rest. So "select all" and Copy give the whole text, with its line breaks. With Super+C the
desktop takes at most 48 KiB. Of a longer text nothing is copied. **A selection with a control
character in it can be copied, but not cut**, also in a field with `.on_text(...)`. A plain field
would not take it back.

**A title** loses the end if it is longer, and all control characters and marks for the direction
of text. This goes for `App::window`, `App::additional_window` and `.window_title(...)`. If
nothing is left of the first one, the name of the app stands there. Other programs of the
desktop may see a title, so keep private paths and texts out of it.

## What a large window costs

When a state changes, Kami builds all views of the window again. It then measures and places
only what is different. So most of the time of a key press is spent on building the views.

One key press or one step of scrolling, with the drawing of the window, took this long:

| Labels and buttons in a `Scroll` | A key press | A scroll |
| --- | --- | --- |
| 200 | 0.15 ms | 0.06 ms |
| 5,000 | 3.3 ms | 0.43 ms |

These are times on the host, an Apple M5 Max, in a release build with a window of 640 × 480
pixels. A guest is slower. [How they were
measured](../../internals/kami/layout-and-measuring.md#costs) is on the internals page. To
repeat them:

```sh
cargo run --release --manifest-path user-std/Cargo.toml -p kami --example keypress
```

A `Paragraph` with 256 KiB of words in a `Scroll` took 0.5 ms for a scroll, and also for a word more
at its end, with the drawing. When all of the text was new, it took 4.5 ms. These are from another
run, while the Mac was busier.

**Watch the memory.** The window of 5,000 elements took up to 20.1 MiB during a key press,
without its pixels, because the old and the new views are there at the same time. The
desktop gives an app 22 MiB in all. So a window of 5,000 such views is close to the limit.
Show fewer at a time, or use a `FileTree` or a `Table`.

A [description](describing-your-window.md) gives at most 4,096 elements, those on the screen
first. The others work as ever.

## Related pages

- [Show rows in a table](table.md)
- [Let people select and copy text](text-and-fields.md)
- [What a click or a key is for](clicks-and-keys.md)
- [Describe your window](describing-your-window.md)
- [Do slow work without stopping your window](background-work.md)
- [Layout and measuring](../../internals/kami/layout-and-measuring.md)
- [Which row a click is for](../../internals/kami/rows-and-clicks.md)
- [Build a Kami form](../../desktop.md#build-a-kami-form)
