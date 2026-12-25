---
title: Let people select and copy text
description: What a person can select in a Paragraph and in a field, with the mouse and with keys, what a copy gives, when a selection goes away, and how a Paragraph shows code, lists and larger letters.
audience: developers
subsystem: kami
topic: text-and-fields
status: current
verified_at: "6a477209fa4c9b2d5062a237f1af1520861d3248"
order: 26
sources:
  - user-std/kami/src/view.rs
  - user-std/kami/src/keys.rs
  - user-std/kami/src/lib.rs
  - user-std/kami/src/menu.rs
  - user-std/kami/src/seen.rs
  - user-std/kami/src/runtime.rs
  - user-std/kami/src/runtime/clipboard.rs
  - user-std/kami/src/runtime/clipboard/tests/strip.rs
  - user-std/kami/src/runtime/selecting.rs
  - user-std/kami/src/runtime/strip.rs
  - user-std/kami/examples/keypress.rs
  - user-std/sumi-ui/src/edit.rs
  - user-std/sumi-ui/src/flow.rs
  - user-std/sumi-ui/src/lib.rs
  - user-std/sumi-ui/src/paint.rs
  - user-std/sumi-ui/src/pictures.rs
  - user-std/sumi-ui/src/rich.rs
  - user-std/sumi-ui/src/scrollbar.rs
  - user-std/sumi-ui/src/selecting.rs
  - user-std/sumi-ui/src/semantics.rs
  - user-std/sumi-ui/src/tests/rich.rs
  - user-std/sumi-ui/src/tests/selecting.rs
---

# Let people select and copy text

A letter names an order, and somebody wants its number in the search field. They drag over the number
in your window, press Super+C, and paste it. This page says which of your texts can do that, what the
copy has in it, and what your app may notice of it.

You need a [Kami app](../README.md#open-your-first-project) and nothing else. **You need no code for
this.** It has been checked with tests on the host, and not in a guest yet.

## Choose the element

| You have | Use | A person can |
| --- | --- | --- |
| A name or a word on one line | `Text` | Read it |
| A text to read, of any length | `Paragraph` | Select and copy it |
| A text to change, on one line | `TextEditor` | Select, copy, cut, paste and type |
| A secret | `Password` | Type and paste. Nothing of it can be copied |

So what somebody may want to copy, such as an address or an error, belongs in a `Paragraph`, also if it
is short.

## Example

A letter, and a field to search with:

```rust
use kami::prelude::*;

fn letter(text: State<String>, search: State<String>) -> Scene {
    Scene::new(move |_| {
        Column::new((
            Scroll::new(Paragraph::new(text.get()).label("Letter").key(1)),
            TextEditor::new(search.binding()).label("Search").key(2),
        ))
    })
}
```

This test selects the first word with the keys. More text at the end leaves the selection as it is, and
another text takes it away:

```rust
#[test]
fn a_selection_is_for_its_letters() {
    let text = State::new(String::from("Order 1042 is not paid."));
    let mut scene = letter(text.clone(), State::new(String::new()));
    scene.update(240, 120, 1).unwrap();
    let id = scene.id(1).unwrap();
    // As after a click on it.
    scene.focus(id).unwrap();
    for _ in 0..5 {
        scene.key(kami::keys::RIGHT, kami::keys::SHIFT, false);
    }
    assert_eq!(scene.selection(id), Some("Order"));
    text.update(|text| text.push_str("\nOrder 1043 is."));
    scene.update(240, 120, 1).unwrap();
    assert_eq!(scene.selection(id), Some("Order"));
    text.set("Ink is sold out.".into());
    scene.update(240, 120, 1).unwrap();
    assert_eq!(scene.selection(id), None);
}
```

## What people can do in a `Paragraph`

| Input | What happens |
| --- | --- |
| Drag | Selects from the letter where the button went down |
| Drag out of the view | Selects on and scrolls. Further away it goes faster. It goes on only while the pointer moves |
| Click | Gives the text the focus and selects nothing |
| Double click | Selects a word. A drag from there selects whole words |
| **Shift** and a click | Moves the end of the selection there |
| Click with the right button | Opens a menu with Copy and Select All. What is selected under the pointer stays selected |
| **Shift** and **Left**, **Right**, **Up**, **Down**, **Home**, **End**, **Page Up** or **Page Down** | Moves the end of the selection by a letter, a line or a page, or to an end of the line |
| **Left**, **Right** | Select nothing, and move the thin line from which the next selection starts |
| **Up**, **Down**, **Home**, **End**, **Page Up**, **Page Down** | Scroll, as without a selection |
| **Super+A**, **Ctrl+A** | Selects all, also what is not in view |
| **Super+C** | Copies to the clipboard of the desktop |
| **Ctrl+C**, or Copy in the menu | Copies to the clipboard of this window alone, as in a field |

If nothing is selected in view, the keys start at the first line in view.

**Tab stops at a `Paragraph` only if it is longer than its view.** The view is the `Scroll` around it,
or else the window. All of a shorter one can be read without any key, and a form with many would need
many presses of Tab. So a short text is selected with the mouse, or by keys after your app called
`Scene::focus`.

**A click on a text takes the focus**, also from a field. What is typed then goes nowhere until the
person goes back to the field. Buttons, names of columns, rows and cells are no `Paragraph`s, and a
click on them does what it always did.

## Show code and lists

`Paragraph::rich` takes a text and the parts of it that look different. A `Rich` has both. The numbers are
bytes of the text:

```rust
use kami::prelude::*;

fn help() -> Rich {
    let text = "Run ls -l:\nto see all files\nto see how large they are\nfor f in *; do\n  open $f\ndone";
    let part = |words: &str, style| {
        let start = text.find(words).unwrap();
        (start..start + words.len(), style)
    };
    let spans = [
        part("ls -l", Style::Code),
        part("to see all files", Style::Item),
        part("to see how large they are", Style::Item),
        part("for f in *; do\n  open $f\ndone", Style::Block),
    ];
    Rich { text: text.into(), spans: spans.into() }
}

fn page() -> Scene {
    Scene::new(|_| Scroll::new(Paragraph::rich(help()).label("Help").large().key(1)))
}
```

| Style | How it looks |
| --- | --- |
| `Code` | In the mono font, within a line |
| `Block` | In the mono font, on a ground of its own. All spaces stay, and a line that is too long ends at any letter |
| `Item` | An item of a list. Its later lines begin below its first word |

Selecting and all that this page says is as in any other `Paragraph`. The `- ` before an item is only drawn.
It is not in your text, so it is in no copy either:

```rust
#[test]
fn a_copy_has_no_signs() {
    let mut scene = page();
    scene.update(300, 240, 1).unwrap();
    let id = scene.id(1).unwrap();
    scene.focus(id).unwrap();
    scene.key(kami::keys::A, kami::keys::CTRL, false);
    assert_eq!(scene.selection(id), Some(&*help().text));
}
```

- **The spans come in the order of their starts.** They can lie in each other, the outer one first, but
  not cross.
- **A span that does not fit is left out**, and the others are shown. It does not fit if it goes beyond
  the text, cuts a character, starts before the one in front of it, or crosses one. So wrong spans cost a
  look and never the text.
- **An item with a number has it in the text.** If an `Item` starts with up to three digits, a point and a
  space, it gets no `- `.
- **An item in an item** is one with spaces before it. Leave them out of its span. They say how
  far in it stands.
- An `Item` counts only at the start of a line, and not in a `Block`. For a second one on the same line
  nothing is drawn.
- **A tab shows as one space** here, because code often has some. A copy still has the tab.
- **An assistant gets the plain text**, without the styles and the drawn `- `.
- If more comes at the end, give the whole text and all spans anew. Only the last lines are worked out
  again, unless a style further up has changed.

`.large()` is for a text that people read, not only look at, such as an answer or a manual. Its letters
have 18 pixels instead of 13, and its lines stand further apart. It works with `Paragraph::new` too. For
any other view it does nothing. If a person has chosen another size of letters, these change as well.

## What a copy gives

- **The text that you gave**, with its line breaks and no others. Where a line only ended because the
  window is narrow, the copy has none.
- **Whole letters.** An accent, a flag or a picture that is made of several characters is one letter.
- **What cannot be shown, too.** A `�` in the window is copied as the character that is there. If the text is
  [longer than 256 KiB](long-windows.md#limits-that-remain), the `…` in its last line stands for all the
  rest, as one letter.
- **At most 48 KiB with Super+C.** Of more nothing is copied, and Kami [tells the
  person](clicks-and-keys.md#copy-cut-and-paste).

## When a selection goes away

- **More text at the end** leaves it. So does a change behind it.
- **A change in it or before it** takes it away, also in the middle of a drag. Kami compares the bytes up
  to the end of the selection.
- **Another place in the window** takes it away if the `Paragraph` has no `.key(...)`. Give it one if other
  views can come before it.
- **The focus** does not matter. Each `Paragraph` and each field keeps its own selection when the person
  goes elsewhere, in another colour. Super+C is for the one that has the focus.
- **If the whole `Paragraph` goes, or its text is empty,** the keys go to the `Scroll` around it if that
  still has a bar. If it loses the bar later, they go on from there too. Otherwise they go to what had the
  focus before the text, such as the field in which the person typed. If that was the `Scroll` itself,
  nothing has them.
- **A press counts only for what was on the screen.** If there are other letters at that place by now, a
  press selects nothing.

## Keep the presses for yourself

Your handlers go before all of this:

- With `.on_point(...)` on a `Paragraph` your app gets the presses, and nothing can be selected in it. It
  takes no focus either.
- `.on_key(...)`, `.on_text(...)` and `.context_menu(...)` on the `Scroll` around it go on working when the
  text has the focus, if the `Scroll` has a bar. If `.on_key(...)` returns `true` for a key, that key
  selects nothing.
- A `.context_menu(...)` on the `Paragraph` takes the place of the menu with Copy. If a view around it has
  one, Kami adds none to the text. Then give the `Paragraph` a menu with `.command(Command::Copy)`.
- With `.on_command(Command::SelectAll, ...)` on a view around it, Ctrl+A is for your app. Super+A still
  selects the text.

**A private text gives nothing.** In a [`private`](describing-your-window.md) part a `Paragraph` cannot be
selected, copied or described, and a `Password` shows no letters to anybody.

Otherwise [a reader of your window](describing-your-window.md#say-what-this-is) gets the selected text as what
"this" means, as with a field. **That goes for a selected text that is scrolled out of view too**, as the
person has marked it. Of the rest of a `Paragraph` a reader gets only [what is in
view](describing-your-window.md#a-text-that-is-not-all-in-view).

## What it costs

A move of the pointer or a key lays out nothing again. It draws the window with other lines marked. A
`Paragraph` with 256 KiB in a window of 640 × 480 pixels took this long for one step, with the drawing:

| A step | Text with line breaks | One line without any |
| --- | --- | --- |
| A move of a drag | 0.3 ms | 0.6 ms |
| A key that selects a line more | 0.3 ms | 0.5 ms |
| A word more at the end, with all selected | 0.4 ms | 0.5 ms |

These are the medians of 200 steps on the host, an Apple M5 Max, in a release build, and of three runs the
best, as the Mac was busy with other work. A guest is slower. To repeat them:

```sh
cargo run --release --manifest-path user-std/Cargo.toml -p kami --example keypress
```

## What does not work yet

- The text does not scroll while the pointer rests outside of the view. Move it, or turn the wheel.
- Super+A does nothing in a field. Ctrl+A works in both.
- A text that is written from right to left is drawn from left to right, as everywhere in Kami. So a
  selection goes from left to right too.
- In a window for such a language, how far in an item of a list stands does not show for items without a
  number. Lines with a `Block` start at the left there, as code does.
- A selection cannot go from one `Paragraph` into the next one. Put what belongs together in one text.

## Related pages

- [Show a long text](long-windows.md#show-a-long-text)
- [What a click or a key is for](clicks-and-keys.md)
- [Describe your window](describing-your-window.md)
- [Layout and measuring](../../internals/kami/layout-and-measuring.md)
