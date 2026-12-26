---
title: Describe your window to an assistant or a screen reader
description: What a Kami window says of itself, what to add, how to keep a part private, and how to test it.
audience: developers
subsystem: kami
topic: describing-your-window
status: current
verified_at: "c084fa9c7c523c14e3a254bb4678c888f98e35ef"
order: 20
sources:
  - user-std/kami/src/describe.rs
  - user-std/kami/src/describe/tests.rs
  - user-std/kami/src/menu.rs
  - user-std/kami/src/runtime.rs
  - user-std/kami/src/runtime/describing.rs
  - user-std/kami/src/runtime/describing/tests.rs
  - user-std/kami/src/runtime/finding.rs
  - user-std/kami/src/runtime/finding/tests.rs
  - user-std/kami/src/runtime/draw.rs
  - user-std/kami/src/view.rs
  - user-std/kami/tests/views.rs
  - user-std/sumi-ui/src/command.rs
  - user-std/sumi-ui/src/pictures.rs
  - user-std/sumi-ui/src/semantics.rs
  - user-std/sumi-ui/src/semantics/search.rs
  - user-std/sumi-ui/src/semantics/tests/field.rs
  - user-std/sumi-ui/src/semantics/tests/flow.rs
  - user-std/sumi-ui/src/edit.rs
  - user-std/sumi-ui/src/flow.rs
  - user-std/appd/src/guest.rs
  - user-std/appd/src/driver/desktop/clients.rs
  - user-std/windowd/src/layers.rs
---

# Describe your window to an assistant or a screen reader

A person selects two orders in your app and asks an assistant what is selected. The
assistant cannot see pixels. It gets a *description* of the window: a text with the
elements, what is selected and what the app can do. Kami writes most of it without your
help. This page shows what you add, and how to keep things out of it.

**Only Kokoro, the assistant, may read the window of another program**. It came into the
desktop's image on 25 December 2026. In a guest it has [asked](#when-your-app-is-asked) the
terminal for a description, and one Kami app, whose answer the check does not look at. The answers of Kami apps are tested on the host. What you add changes nothing in how the
window looks or works. To ask yourself, see [Ask what is in other windows](reading-windows.md). An
ordinary app gets a refusal.

## Requirements

- A [Kami app](../README.md#open-your-first-project) in Rust. You need no permission and no
  other crate for a description. To export an action you also need `sumi`, which the example
  below uses.
- The tests run on your host. They need no desktop.

## See what your window says already

A test can describe any `Scene`, without a desktop. `text` prints the description:

```rust
use kami::{prelude::*, semantics::{Surface, text}};

let window = Surface { session: 1, generation: 1, window: 1 };
let mut scene = Scene::new(|_| Button::new("Send", || {}).describe("Sends the invoice to the customer."));
scene.update(400, 300, 1)?;
println!("{}", text("Shop", "Order", &scene.describe(window)?));
```

```text
window "Order" of app "Shop"
selected: nothing
commands: none
contents:
  button "Send". "Sends the invoice to the customer."
```

`update` gives the window its size. Before it, `describe` returns `Error::NoWindow`. The
three numbers in `Surface` say which window is meant. In a test any numbers but 0 will do.

### Told without your help

- What each element is, and its label.
- The text of a field, a `Paragraph` or a `Text`. Of a longer one only [what is in
  view](#a-text-that-is-not-all-in-view).
- Whether a checkbox or radio button is set, which tab is open, how far
  a progress is, and the colour of a `Text::status` as a word.
- The rows of a list or a [table](table.md#what-a-reader-is-told) that are in view, their place,
  how many there are, and which are selected. Of a table also the names of the columns, by
  which one it is sorted, and [what its numbers count](table.md#let-an-assistant-search-all-rows).
- How far an area is scrolled, and what has the focus.
- What is scrolled out of sight too. Only the content of a `Text` or a `Paragraph`, the text of a
  field and the values in a drawing are then replaced by their length, and the rows of a list or a
  table are left out. Labels, descriptions, things, states, progress, the word of a status and what the
  [subject](#say-what-this-is) names are given, within the limits.
- The numbers that you gave to rows and items: the ids of the rows in view, and the `key` of
  each drawn part and of each selected item. The printed text does not show them, but the
  reader gets them. **Do not use a number there that is itself private.** The `.key(...)` of a
  view is not given.
- What cannot be used now, because a [`Dialog`](clicks-and-keys.md#ask-in-a-dialog) is open: all
  behind it is `disabled`.
- That a copy or a paste came to nothing, as long as Kami [says so over your
  window](clicks-and-keys.md#what-kami-drops). It is a text with the value `warning`. It is there also if
  that was in a password field or a private part.

So give each field, list, table, drawing, progress and `Paragraph` a `.label(...)`. For a reader the
text beside a field is just another text. The label of a `Paragraph` is only for a reader, and is not
shown.

Popup menus are not described, also while they are open.

### A text that is not all in view

A person sees only a part of such a text, and an assistant gets no more than that:

```text
  field "Note": "…, but not on a rainy day", 33 bytes more
```

| Text | What is told |
| --- | --- |
| A field | The letters in view |
| A [`Paragraph`](long-windows.md#show-a-long-text) | The lines in view. Of a line that is cut off at a side, only the letters in view |
| A `Text` or `Text::status` of more than 256 bytes | The letters in view |
| A shorter one | All of it, as soon as any part of it is in view |

Letters are told whole, also if only a part of one is in view. A `Paragraph` shows only whole lines, unless
there is [room for none](long-windows.md#show-a-long-text), so only those are told. The reader learns how many bytes there are besides.

**A `…` in front says that something is missing before.** Without it, what is left could say the
opposite: "Do not" can stand in the line above "delete the orders". In a line of a `Paragraph` that is
cut off at a side, a `…` also stands where the letters are missing. For what is missing after the end
there is only the number of bytes. A reader cannot tell this `…` from one that your app wrote.

- **The rest is not told.** There is one exception: a text that the person selected in a field or a
  `Paragraph`, if it is [what "this" is](#say-what-this-is). They marked it, so it is told also where it is
  out of view.
- **If an assistant needs more, say it yourself,** such as with
  [`.describe(...)`](#say-more-about-an-element).
- A field opens with the caret at the end, so the end is in view first. When the person goes
  elsewhere in the text, another part is told.
- In a test the size that you give to `update` decides what is in view.

This is about texts. A name, such as the label of a button or a row in view, is told whole, within
the limits, also if the edge of the window cuts it off.

### Never told

- **What is in a `Password`**: not the text, not its length, not that it changed, and not whether it
  is empty. Its label is told, its place, whether it has the focus, and whether it is required or
  disabled. If it is scrolled out of view and somebody types in it, the `Scroll` around it moves
  back to it, and a reader can see that. That can also [bring a list into
  view](#keep-a-part-to-the-app).
- **What is in a part you marked [private](#keep-a-part-to-the-app)**, not even its label. But
  some signs of it remain.
- **What is in a column of a table that is [`private`](table.md#a-column-that-only-the-person-sees)**, and its
  name. A gap between the other columns shows that something is there.

### Rows that are out of view

A description has only the rows in view, the number of all, and those that are [selected](#say-what-this-is).
But **what a person can scroll to, an assistant can find.** It can ask your app which rows of a table are the largest,
or belong to one customer, and gets those rows [without anything moving in the
window](table.md#let-an-assistant-search-all-rows). So a row is not kept back by being out of view. If nobody
but the person may have it, make its column or the table private.

The rows of a list are not searched. Only a table can be. Sumi answers such questions already, but Kokoro does not ask
them yet.

### When your app is asked

You need no code for this. An app that runs with `App::run` tells the desktop at its start that it
can describe its windows, and answers each request. It never sends a description unasked.

**A window on the desktop that is shown is described, also if other windows cover it**, a part of it or all.
"In view" on this page means not scrolled away or cut off, whatever lies over the window. The answer is "not
now" if the window is minimised or on another desktop, if it has had no picture yet, or if the screen is locked
or shows a question of the system. It is "not now", too, while your app still waits for the document that it was
opened with. An app that is ready to end answers that the window is gone.

**What is told of a covered window is what your app has now.** The desktop takes no pictures of it, so the last
one can be older: a message that came while the window was covered is told before the person has seen it. If
your app stops its work while it is covered, what it had then is told.

**This also goes for a window that opened wholly behind others**, for example when a session is restored. It can be
described before anybody has seen it. The list of windows has its name from the start.

What this means for your code:

- **The window is brought up to date first.** So a request can run the function that builds your
  views, and the closures of `shows`, `subject` and `enabled`. As at any other time, they should only
  read.
- **A request can come at any moment**, also while a paste waits for its text. The description then has
  the window as it was before the paste.
- **A search is asked in the same way,** and only when a description could be. If the window leaves the
  desktop meanwhile, the search ends and nothing of it is told. It goes on only while there is no input.
- **A large window is sent in several parts.** All of them are of the same moment, also if your window
  changes meanwhile.

Host tests hold this. Kokoro is the only program that may ask, and in a guest it has asked the terminal and one
Kami app, whose answer the check does not look at.
`Scene::describe`, which [your tests](#test-what-your-window-says) call, does not look at whether a
window can be seen.

## Say more about an element

| Call | Says | Prints |
| --- | --- | --- |
| `.describe("…")` | What the label does not, in one short sentence | `button "Send". "Sends the invoice to the customer."` |
| `.required(true)` | It has to be filled in or chosen | `field "Name", required, empty` |
| `.busy(true)` | It is still loading or working | `progress "Printing": "40%", busy` |
| `.thing(Thing { … })` | What it stands for in your app | `text "North Paper", "order" "1042"` |

- `describe` takes 256 bytes. The end of a longer text is cut.
- `required` counts for fields, passwords, checkboxes, radio buttons, lists, tables and drawings.
  Others leave it out.
- The `kind` of a `Thing` is a word of your own, at most 32 bytes of `a-z`, `0-9`, `.`, `_`
  and `-`. `media` is a type such as `text/plain`, or empty.
- A `Password` takes only `required`. The other three are ignored there.

## Say what a drawing shows

Kami cannot know what you paint. Without help a `Drawing` gives only its label. `shows`
returns its parts:

```rust
use kami::{Drawn, prelude::*};

let sold = State::new(vec![120, 80]);
let mut scene = Scene::new(move |_| {
    let sold = sold.clone();
    Drawing::new("Sold in each week", |_, _| { /* a bar for each week */ }).shows(move || {
        let week = |(n, sum): (u64, u32)| Drawn {
            key: n,
            label: format!("Week {n}"),
            value: Some(format!("€ {sum}")),
            ..Drawn::default()
        };
        (1..).zip(sold.get()).map(week).collect()
    })
});
```

```text
  drawing "Sold in each week"
    item "Week 1": "€ 120"
    item "Week 2": "€ 80"
```

The closure runs only when somebody asks. Read the same state in it as in the code that
paints. Only the first 256 parts are given. Of a chart with many points give a summary: the
highest, the lowest, the sum of each month.

`shows` does nothing on other elements. They know what they show.

## Say what "this" is

"What is selected here?" needs one answer. Without your help it is the selected rows of the
list or table, or the selected text of the field that last had the focus. If nothing is selected in
the later one of the two, it is the other. A press on a button changes nothing. A `Paragraph` in which
[something is selected](text-and-fields.md) counts as a field here.

If nothing is selected in the list or table that last had the focus, or none had it, the only one
with selected rows takes its place, as on a page that a person comes back to. A selected text in the
field goes before it. If several have selected rows, there is no answer. Kami remembers only the
last list or table that had the focus. An earlier one counts like all others. For this a list or
table counts **once it has been on the screen**, wherever it is scrolled to now, until it leaves the
window. So:

- **Give the list of each page a `.key(...)` of its own.** Without one, Kami takes a list at the
  same place on the next page for the same list, and it counts as seen.
- A list that moves into another container counts again from the next picture on.
- **In a test, paint the window before you describe it.** See [Test what your window
  says](#test-what-your-window-says).

Two reasons to say it yourself with `subject`, on the root view:

- **A row of a list has more to it than its label.** You can give the order behind the row, with
  cells such as the customer and the total. A table gives its cells without your help, and what a
  row stands for with [`RowData::thing`](table.md#what-a-reader-is-told).
- **Rows are selected in several lists.** None of them counts, unless it is the last one that had
  the focus.

`open_thing`, also on the root view, says which document or folder is open. It is given
beside what is selected.

This window uses both, and a command:

```rust
use kami::{Effect, Item, Schema, Selected, Spec, Thing, prelude::*};
use sumi::action::{Caller, Method, Type};

fn order(number: u64) -> Thing {
    Thing {
        kind: "order".into(),
        name: number.to_string(),
        media: String::new(),
    }
}

fn shop() -> Result<App, kami::Reject> {
    let picked = State::new(vec![1042]);
    let note = State::new(String::new());
    let method = Method {
        name: "paid".into(),
        arguments: vec![],
        result: Type::Unit,
        policy: Caller::Private,
    };
    let paid = Spec::new(Command::Custom("shop.paid".into()), "Mark as paid", Schema::None)?
        .explain("Marks the selected orders as paid.", Effect::Changes, true)?
        .exported("paid")?;
    App::new("Shop")
        .export(method, |_| None)?
        .window("Orders", move |_| {
            let rows = vec![(1042, "North Paper".into()), (1043, "Studio Ink".into())];
            let now = picked.clone();
            Column::new((
                FileTree::new(rows, picked.binding())
                    .label("Orders")
                    .key(1)
                    .on_command(
                        Command::Custom("shop.paid".into()),
                        |row| row.is_some(),
                        |_| { /* mark it as paid */ },
                    ),
                TextEditor::new(note.binding())
                    .label("Note")
                    .describe("Printed on the invoice."),
                Row::new((Text::new("Our margin"), Text::new("41 percent"))).private(),
            ))
            .open_thing(Thing {
                kind: "folder".into(),
                name: "Orders 2026".into(),
                media: String::new(),
            })
            .subject(move || {
                let selected = now.get();
                Some(Selected::Items {
                    key: 1,
                    total: selected.len() as u64,
                    items: selected
                        .into_iter()
                        .map(|number| Item {
                            key: number,
                            thing: Some(order(number)),
                            ..Item::default()
                        })
                        .collect(),
                })
            })
        })
        .command(paid)
}
```

It prints:

```text
window "Orders" of app "Shop"
open: "folder" "Orders 2026"
selected: 1 of 2
  "order" "1042"
commands:
  "paid" "Mark as paid": changes, can be undone. "Marks the selected orders as paid."
contents:
  list "Orders", 2 rows, rows 1 to 2 shown
    item "North Paper", 1 of 2, selected
    item "Studio Ink", 2 of 2
  field "Note", empty. "Printed on the invoice."
  (private part)
```

For `subject`:

- The first `key` is the `.key(...)` of the element with the selection. Exactly one element
  in the window may have it.
- `total` counts all that is selected. Of `items` the first 64 are read, so you need not
  build more.
- For a text that you draw yourself, return `Selected::Text { key, total, text }`. `total`
  is its whole length in bytes.
- Return `None` to let Kami decide. Return `Items` with `total: 0` and no items to say that
  nothing is selected.
- It is called only when somebody asks.

On any other view than the root, `subject` and `open_thing` are ignored.

## Describe a command

A command is described only if you export it as an action. In the example above:

1. **Export the method** with `App::export`. Its handler does the work when another program
   calls it. `|_| None` in the example declines every call. A live app also [declares the
   action in `app.toml`](../../desktop.md#register-commands-and-actions).
2. **Explain the command** with `Spec::explain`: one sentence, what it does to the person's
   things, and whether that can be undone. The effect is `Effect::Shows`, `Changes`,
   `Deletes` or `SendsOut`. Choose the strongest that is true.
3. **Name the arguments**, if there are any, with `.argument("name")` for each, in the order
   of the method.
4. **Give it the action's name** with `.exported("paid")`, after `explain`.
5. **Register it** with `App::command`, after `window` and `export`.

This gives nobody the right to call the action. `policy` and the manifest decide on that. A
reader shows your sentence and the effect as what the app claims.

`not possible now` is added if the command would do nothing. Kami asks the `enabled` closures
of `on_command`, in this order:

1. The element with the selection, then the view around it, and so on up to the root. The
   first one that takes the command decides, also if it says no.
2. If none of these takes it, all other views that do. One yes is enough.
3. If no view takes it, it counts as possible.

While a `Dialog` is open, a command that only something behind it takes is not possible. If the
selection is behind it, the first step is left out. This is only told. A call of the action still
runs in your app.

A private part and a `Password` are never asked. So a command that only a private part takes
counts as possible. The closures are called often, so keep them short and without side
effects.

Each of these returns `Reject::Invalid`:

- an empty sentence, or one over 256 bytes or with a control character;
- `exported` without `explain` before it, or a name with other characters than `a-z`, `0-9`,
  `.`, `_` and `-`;
- more than 8 arguments, the same name twice, or a name over 32 bytes;
- a command for a method that was not exported before, with another number of arguments, or
  with arguments that are not `String`, `Integer` or `Boolean`;
- a second command for the same method;
- one of the commands that Kami registers itself, such as `Save` or `Copy`. Use a
  `Command::Custom`.

Only the main window can have described commands. Further windows say `commands: none`.

## Keep a part to the app

Mark a view with `.private()`, and all that is in it is private too. On the root view this
holds for the whole window.

| A reader learns | A reader does not learn |
| --- | --- |
| That there is a private part | Its label |
| Exactly what it is: a password field, a checkbox, a dialog, a list, … A tab counts as a button | What is in it |
| In which element and between which others it stands | Where on the screen it is |
| How many private parts there are | That it has the focus |
| | That something in it changed |

Some signs of it remain. Watch these yourself:

- **That it is there can tell something.** If you show a private part only when there is a
  loss, a reader learns of the loss. Keep it there always. Mark the container and not each
  entry, as private parts can be counted.
- **A `Scroll` around it moves** to show what gets the focus or is typed in it. In a list it
  shows the chosen row, also when an arrow key moves the choice. How far it is scrolled is
  told, and where the elements around are. With 30 private buttons in a `Scroll` its position
  told which one had the focus. If that must not be seen, make the outermost `Scroll` around it
  private.
- **The focus can tell something.** If it was on an element that is told and is now on none,
  it is probably in a private part.
- **Do not share its state with an element outside.** If one of several radio buttons is
  private and gets chosen, the others show that it was. Mark the whole group.
- **Do not repeat private text** in a label, a title, a description, a `thing`, `open_thing`
  or `subject`. Kami cannot see that it is private.
- **Do not let `enabled` tell it.** If a command outside is possible only while the private
  margin is negative, a reader learns that.
- **The size can tell something.** What is around a private part moves when it grows, as it does on
  the screen. The length of a `Scroll` around it is told too and includes the part, so a reader can
  work out about how many lines it has. If that must not be seen, make the outermost `Scroll` around
  it private.
- **It can bring a list into view,** by its size or by scrolling. The first picture of a list with
  selected rows can change [what "this" is](#say-what-this-is). A reader learns only that the list
  was shown. A `Password` can do this too.
- Everything else in the window can be read, also [what is scrolled out of
  sight](#told-without-your-help).

A `Password` does not need it, except to hide that a `Scroll` moves back to it when somebody
types. For that, too, make the outermost `Scroll` around it private. If your app can show the
password in a `TextEditor`, mark that one private.

## Test what your window says

```rust
use kami::semantics::{Surface, text};

#[test]
fn the_window_says_which_order_is_selected() {
    let window = Surface { session: 1, generation: 1, window: 1 };
    let mut app = shop().unwrap();
    let scene = app.scene().unwrap();
    scene.update(400, 300, 1).unwrap();
    let said = text("Shop", "Orders", &scene.describe(window).unwrap());
    assert!(said.head.contains("selected: 1 of 2\n  \"order\" \"1042\"\n"));
    assert!(!said.contents.contains("margin"));
}
```

Test above all that nothing private is in it. The text has no keys and no places on the
screen. To check these, look at the `nodes` and the `subject` of the `Snapshot` that
`describe` returns. Compare whole texts only where the wording matters to you. [The text of a
window description](../../reference/kami/description-text.md) explains each word.

`App::scene` gives the main window. For another window test the `Scene` that you build for
it.

**If Kami decides what "this" is, paint first.** Until some part of a list was in a picture, its
rows do not count for the line `selected:`, unless it is the last list that had the focus. One
picture is enough, also if the selected row itself is scrolled out of view in it. Under `contents` a
row in view says `selected` in any case:

```rust
use kami::{Canvas, Format};

#[test]
fn a_list_is_this_once_it_was_seen() {
    let picked = State::new(vec![1042]);
    let mut scene = Scene::new(move |_| {
        let rows = vec![(1042, "North Paper".into()), (1043, "Studio Ink".into())];
        FileTree::new(rows, picked.binding()).label("Orders").key(1)
    });
    scene.update(400, 300, 1).unwrap();
    let window = Surface { session: 1, generation: 1, window: 1 };
    let said = |scene: &mut Scene| text("Shop", "Orders", &scene.describe(window).unwrap()).head;
    assert!(said(&mut scene).contains("selected: nothing"));

    let mut pixels = vec![0; 400 * 300];
    let mut canvas = Canvas::new(&mut pixels, 400, 300, 400, 1, Format::Opaque).unwrap();
    scene.paint(&mut canvas, true).unwrap();
    assert!(said(&mut scene).contains("selected: 1 of 2"));
}
```

**Click what you find.** `scene.click(node, 0)` clicks an element, a row or the name of a column
from the `nodes`, in the middle of what is in view of it. With `keys::CTRL` in the place of 0 that
key is held. For something out of sight it returns an error. `Ok` does not mean that the element got
the click: a dialog in front or an open menu takes it, as with a real one. [Show rows in a
table](table.md#a-whole-window) has an example.

## Mistakes

A mistake never stops the window. Kami leaves out what is wrong and writes a line to the
app's error output:

| Line | What to do |
| --- | --- |
| `kami: the thing of "North Paper" is left out: "Order" is no kind` | Use small letters, digits, `.`, `_` and `-`, at most 32 bytes |
| `kami: the thing of "Ink" with key 7 is told without "paper", which is no media type` | Use a type such as `text/plain`, or leave it empty |
| `kami: the thing of what is open is left out: "Order folder" is no kind` | The same for `open_thing` |
| `kami: the thing of what is selected is left out: "X" is no kind` | The same for `subject` |
| `kami: what is selected is left out: the key 3 is not that of one element that may be told` | Give one element of the window this key. The line is the same if the element is private or a password, or if two have the key |
| `kami: the amount of column "Total" in "Orders" is left out: it has more than 6 digits, or its unit is no word of up to 8 letters` | Write the unit in letters, such as "EUR", or leave it empty |
| `kami: the window is not described: it was asked for with a wrong surface` | A number in `Surface` is 0 |
| `kami: the window is not described: the numbers for elements are used up` | After about four billion elements. Open the window again |

The name in the first line is the label of the element, and `with key 7` follows if it has a
key. Each line comes once for as long as the mistake lasts, and at most 20 with one
description.

**Look for these lines in your tests**, with `cargo test -- --nocapture`. An app that the
desktop starts has no error output, so they are lost there.

A description that is too large is no mistake. It is cut, and says `(cut short)`. [Limits of
a window description](../../reference/kami/description-limits.md) has all numbers.

## Related pages

- [Ask what is in other windows](reading-windows.md)
- [Show rows in a table](table.md)
- [Let people select and copy text](text-and-fields.md)
- [Scroll, and show thousands of elements](long-windows.md)
- [How a window describes itself](../../internals/kami/describing-windows.md), and [how an app is
  asked](../../internals/kami/describing-windows.md#how-an-app-is-asked)
- [Register commands and actions](../../desktop.md#register-commands-and-actions)
