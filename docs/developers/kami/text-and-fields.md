---
title: Let people select and copy text
description: What a person can select in a Paragraph and in a field, with the mouse and with keys, what a copy gives, when a selection goes away, how a Paragraph shows code, lists and larger letters, how to put labels in a field, and how to offer what its words can mean.
audience: developers
subsystem: kami
topic: text-and-fields
status: current
verified_at: "72c06d98600b8e70e88f9f47e1fe89d4dc8943d1"
order: 26
sources:
  - user-std/kami/src/view.rs
  - user-std/kami/src/chips.rs
  - user-std/kami/src/keys.rs
  - user-std/kami/src/lib.rs
  - user-std/kami/src/menu.rs
  - user-std/kami/src/secrets.rs
  - user-std/kami/src/seen.rs
  - user-std/kami/src/runtime.rs
  - user-std/kami/src/runtime/chips.rs
  - user-std/kami/src/runtime/clipboard.rs
  - user-std/kami/src/runtime/clipboard/tests/strip.rs
  - user-std/kami/src/runtime/lost.rs
  - user-std/kami/src/runtime/secrets.rs
  - user-std/kami/src/runtime/selecting.rs
  - user-std/kami/src/runtime/strip.rs
  - user-std/kami/tests/looks.rs
  - user-std/kami/examples/keypress.rs
  - user-std/sumi-ui/src/chips.rs
  - user-std/sumi-ui/src/edit.rs
  - user-std/sumi-ui/src/flow.rs
  - user-std/sumi-ui/src/lib.rs
  - user-std/sumi-ui/src/paint.rs
  - user-std/sumi-ui/src/pictures.rs
  - user-std/sumi-ui/src/rich.rs
  - user-std/sumi-ui/src/scrollbar.rs
  - user-std/sumi-ui/src/selecting.rs
  - user-std/sumi-ui/src/semantics.rs
  - user-std/sumi-ui/src/tests/chips.rs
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
| Things that go along with such a text | `.chips(...)` on the `TextEditor` | See them as [labels in the field](#put-labels-in-a-field), press them and take them away |
| Things that its words can mean, such as apps with that name | A `Match` for each, [above or below the `TextEditor`](#offer-what-the-words-can-mean) | Choose one while they type |
| A secret | `Password` | Type. It takes no paste, and nothing of it can be copied |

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

Buttons, names of columns, rows and cells are no `Paragraph`s, and a click on them does what it always
did.

### Type on after a click on a text

A click on a text takes the focus, also from a field. The person can still type on at once:

| Input while a `Paragraph` or a `Scroll` has the focus | What happens |
| --- | --- |
| A letter, Space, or a paste with **Super+V** or **Ctrl+V** | The focus goes to the field, and the letter or the text comes in there |
| **Return** | The focus goes to the field, and nothing else. Your `.on_key(...)` of the field does not hear of it. The next Return is for the field |
| All other keys of the [table above](#what-people-can-do-in-a-paragraph) | They stay with the text |

The field is the one in which the person was last, also if something else, such as a button, had the focus
in between. When a `Dialog` with a field of its own closes, it is again the one from before the dialog. If
there was none or it is gone, it is the `Password` for which the person still types, or else the one with
`.autofocus(true)`. If there is neither, or if the field is read-only or behind a dialog, the keys stay
where they are and do nothing. What is selected in the text stays selected.

**If that field was a `Password`,** the letters go there. A paste does nothing there.

### When a password goes away or a dialog opens over it

People look at the keyboard while they type a password. If your app takes the `Password` away meanwhile,
another field has the focus, and everybody could read there what they type on. If it opens a `Dialog`,
their Return would press a button that they have not seen. So Kami leaves out what is typed then, also
after a click on a text. Letters and all other keys do nothing, also Return, Space and shortcuts. Only a
copy goes on, and of a paste the person is told that it brought nothing.

| What your app does while somebody types a password | Keys do nothing until |
| --- | --- |
| It takes the `Password` away | no key came for 2 seconds, or the person clicks somewhere or presses **Tab** |
| It opens a `Dialog` | the dialog was on the screen for half a second (500 ms) and no key came for as long, or the person clicks into it. **Tab** works after that half second on the screen |
| It opens a `Dialog` with a `Password` in the place of the first one | the same half second |
| It asks for the focus and leaves the first `Password` in the window | They go to the new element at once |

- **The time begins when the person can see the change.** Each key that does nothing begins it anew, and
  so does **Shift**. Whoever has waited can begin with a capital letter.
- **A click or Tab must go to something that takes the focus:** a field, a button or a list. A text or a
  `Scroll` does not count.
- **A Return that the password takes ends it before it begins.** If `.on_key(...)` of the `Password` returns
  `true` for Return, the person is done with it. A `Dialog` that you open then has the keys at once, and so
  has the field that comes next. A second Return right after it presses the button of that `Dialog`.
- **This is so for each `Dialog`,** also for one with a `Password` or with nothing but a text. If it closes
  and the same `Password` has the focus again, the letters go on there. If the `Password` goes with the
  dialog, the 2 seconds begin.
- **If your app only takes away what had the focus,** such as a `Scroll`, or if that has nothing to scroll
  any more, the focus goes back to the `Password` for which the person types.
- **If the person was not in a password,** a `Dialog` has the keys at once.

**What Kami cannot prevent.** It only knows how long nobody has pressed a key. Some people look for each
letter. Who types more slowly than one key in 2 seconds types on into your next field, where it can be
read. Who types more slowly than one key in half a second can press a button in your dialog, and has left
the password by that. If you then take both away, the next letters can be read in the field that comes. So
take a `Password` away, or open a `Dialog` over it, only after the person has sent the password.

If your app asks for the focus while the `Password` stays in the window, the letters go to that field at
once, and can be read there. So do that only when the person expects it. As soon as they press a key there
after a pause of half a second, they have left the password. If you take it away before that, the 2 seconds
begin. A field asks when its `.autofocus(...)` becomes `true` and when it is new. One without a `.key(...)`
is also new if you add or take away something above it, so give a field with `.autofocus(...)` a key.

You need no code for this. In a test that calls `Scene::commit_text` say with `Scene::set_time` what time it
is, or give a field the focus with `Scene::focus`.

An app that has a use for the letters keeps them. With `.on_text(...)` on the text or on the `Scroll`
around it, all of them come there. If `.on_key(...)` there returns `true` for a key, that letter does not
go to the field. Right after a [paste that got no text](clicks-and-keys.md#copy-cut-and-paste) your
`.on_key(...)` is not asked, and the letter goes to the field.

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

## Put labels in a field

A search in some folders, or a message with some documents: the folders and the documents go along with
the text. Show them as labels in the field. A person takes one away with its `×`:

```rust
use kami::prelude::*;
use std::rc::Rc;

fn search(text: State<String>, folders: State<Vec<(u64, &'static str)>>) -> Scene {
    Scene::new(move |_| {
        let labels = folders.get().into_iter().map(|(key, name)| {
            let folders = folders.clone();
            let remove = move || folders.update(|all| all.retain(|its| its.0 != key));
            Chip {
                key,
                label: name.into(),
                remove: Some(Rc::new(remove)),
                press: None,
            }
        });
        TextEditor::new(text.binding())
            .label("Search")
            .key(100)
            .autofocus(true)
            .chips(labels.collect())
    })
}

#[test]
fn one_backspace_too_many_removes_nothing() {
    let folders = State::new(vec![(1, "Orders"), (2, "Prices")]);
    let mut scene = search(State::new(String::new()), folders.clone());
    scene.update(300, 100, 1).unwrap();
    scene.key(kami::keys::BACKSPACE, 0, false);
    // It only marked the last label.
    assert_eq!(scene.focused(), scene.id(2));
    assert_eq!(folders.get().len(), 2);
    scene.key(kami::keys::BACKSPACE, 0, false);
    assert_eq!(folders.get(), [(1, "Orders")]);
}
```

| Part of a `Chip` | What it is for |
| --- | --- |
| `key` | Which one it is, as with [`.key(...)`](clicks-and-keys.md#give-each-row-a-key). It must be another one than those of the other labels |
| `label` | Its text. If it is wider than the field, it ends in `…` |
| `remove` | Runs when the person takes it away. Leave it out of your next view then. With `None` it has no `×` and stays |
| `press` | Runs when the person presses the label itself. With `None` a click only gives it the focus |

| Input | What happens |
| --- | --- |
| Click on a label | It gets the focus, and `press` runs |
| Click on its `×` | `remove` runs, and the field has the focus |
| Second press of a double click on a `×` | Nothing, whatever is under the pointer by then |
| **Left** or **Backspace** at the start of the text | The last label gets the focus. A held Backspace stops at the start of the text |
| **Left**, **Right** on a label | To the next one. Right on the last label goes back to the text |
| **End** on a label | To the end of the text |
| **Return**, **Space** on a label | `press` runs |
| **Backspace**, **Delete** on a label | `remove` runs, and the field has the focus. A held key does nothing |
| A letter or a paste on a label | It comes into the text, and the label stays |
| **Tab** | Past the field with all its labels |

All other keys on a label go to `.on_key(...)` of the field. Return and Space never do, also not with
**Shift** or another modifier.

- **Labels come before the text**, in up to three lines with it. More of them scroll in the field, and it
  shows its last line at first. There is no greatest number.
- **Typing moves no label.** Beside the last one the text has at least 60 pixels, or a line of its own.
- **A press can wait until all are seen.** Give their keys to
  [`only_with_in_view`](clicks-and-keys.md#count-a-press-only-for-what-the-person-saw) of your button. A
  label that is only half in view does not count, nor one so narrow that not even its first letter shows.
  If your labels need more than three lines, they are never all in view at the usual height. So give the
  field the height for them, with `.grow(1)` in a `Column`. If the window is too small for that, switch
  your button off and say why. Labels are never folded into "and 5 more", as nobody would see what those
  are.
- **An assistant gets each label** as a button in the field, and its `×` as a button "Remove" with the name
  of the label, also those that are out of view.
- `.quiet()` shows a field without a box around it, on a lighter ground. It is for a window that is mostly
  this field. It works with and without labels.
- `.chips(...)` and `.quiet()` do nothing for any other view.

## Offer what the words can mean

Somebody types `te`, and that can be the Terminal or the Text viewer. Show each of them as a `Match` beside
the field, and mark the one that Return opens. The person goes on typing all the time:

```rust
use kami::prelude::*;

const NAMES: [&str; 3] = ["Print Shop", "Text viewer", "Terminal"];

/// `at` counts the rows from the field up. `opened` is what the person chose.
fn finder(words: State<String>, at: State<usize>, opened: State<Option<usize>>) -> Scene {
    Scene::new(move |_| {
        let typed = words.get().to_lowercase();
        // The best one last, next to the field.
        let fits = |&n: &usize| !typed.is_empty() && NAMES[n].to_lowercase().contains(&typed);
        let found: Vec<usize> = (0..NAMES.len()).filter(fits).collect();
        let marked = found
            .len()
            .checked_sub(1)
            .map(|last| last - at.get().min(last));
        let rows: Vec<View> = found
            .iter()
            .enumerate()
            .map(|(row, &n)| {
                let opened = opened.clone();
                let press = move || opened.set(Some(n));
                Match::new(NAMES[n], "App", Some(row) == marked, press).key(1 + n as u64)
            })
            .collect();
        let (at, opened) = (at.clone(), opened.clone());
        let field = TextEditor::new(words.binding())
            .label("Find an app")
            .key(100)
            .autofocus(true)
            .on_key(move |key, _, _| {
                match (key, marked) {
                    (kami::keys::UP, Some(row)) => at.set(found.len() - 1 - row.saturating_sub(1)),
                    (kami::keys::DOWN, _) => at.set(at.get().saturating_sub(1)),
                    (kami::keys::RETURN, Some(row)) => opened.set(Some(found[row])),
                    _ => return false,
                }
                true
            });
        Column::new((Text::new("").grow(1), Column::new(rows).grow(0), field))
    })
}

#[test]
fn return_is_for_the_marked_row() {
    let (words, opened) = (State::new(String::new()), State::new(None));
    let mut scene = finder(words.clone(), State::new(0), opened.clone());
    scene.update(300, 200, 1).unwrap();
    scene.commit_text("te");
    scene.update(300, 200, 1).unwrap();
    // The keys stay in the field.
    assert_eq!(scene.focused(), scene.id(100));
    scene.key(kami::keys::RETURN, 0, false);
    assert_eq!(opened.get(), Some(2));
    scene.key(kami::keys::UP, 0, false);
    scene.update(300, 200, 1).unwrap();
    scene.key(kami::keys::RETURN, 0, false);
    assert_eq!(opened.get(), Some(1));
}
```

`Match::new` takes four things:

| Part | What it is for |
| --- | --- |
| `name` | What the row stands for. It can come from outside |
| `beside` | What that is, such as `App`, at the end of the row in a weaker colour. If there is no room for both, the name is cut and this stays, so no name can hide it |
| `marked` | Whether Return in the field is for this row. Mark at most one |
| `press` | Runs when the person clicks the row |

- **The keys stay in the field.** So your app moves the mark in the field's `.on_key(...)`, and does there what
  Return is for. Return `true` for these keys.
- **Give each row the `.key(...)` of what it stands for**, and not its place. Then a click is for the row that the
  person saw, also if the list has just changed.
- **Put the best one next to the field.** Above the field it is the last one. So it stays where it is while the
  others come and go. If the window gets another height for the rows, the field moves too. So do not make it
  lower while the person types.
- **What a name says proves nothing.** An app can be called `Ask Kokoro`. Say in `beside` what your app knows of it.
- **A reader of the window** gets each row as a button, with `beside` as its value.

### Select the old words when the person comes back

A field can keep its words while the window is closed. With `.selected_anew(time)` they get selected each time
that `time` is another number than in the last view, so the next letter takes their place. Count one up when the person
comes back. The first view of a field selects nothing by it. It works only for a `TextEditor`.

## Take a paste of several lines

A `TextEditor` has one line, so it refuses a text with line breaks. With `.paste_as_one_line()` it takes
it: each run of line breaks, with the spaces and tabs around it, becomes one space. So the person sees all
that your app will send.

```rust
use kami::prelude::*;

fn question(text: State<String>) -> Scene {
    Scene::new(move |_| TextEditor::new(text.binding()).autofocus(true).paste_as_one_line())
}
```

- **Pasted code loses its lines**, and the spaces at the start of each. Use it for questions and names,
  not where the lines matter.
- A tab within a line and other control characters are still refused, with all of the paste.
- The [limit of the field](long-windows.md#limits-that-remain) counts for the one line.
- With `.on_text(...)` your handler gets the one line.
- It is only about a paste. What your app puts into the field stays as it is.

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
- A field without [`.on_text(...)`](long-windows.md) or
  [`.paste_as_one_line()`](#take-a-paste-of-several-lines) takes no text with a line break. After
  **Super+V** with one Kami [tells the person](clicks-and-keys.md#copy-cut-and-paste) that nothing was
  pasted. No field shows several lines.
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
