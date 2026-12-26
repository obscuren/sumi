---
title: What a click or a key is for
description: What your handlers get when several clicks and keys come before the next picture, what a key on a row or a prompt guards against, how a press counts only for what the person saw, and when you have to ask first.
audience: developers
subsystem: kami
topic: clicks-and-keys
status: current
verified_at: "72c06d98600b8e70e88f9f47e1fe89d4dc8943d1"
order: 25
sources:
  - user-std/kami/src/seen.rs
  - user-std/kami/src/menu.rs
  - user-std/kami/src/runtime.rs
  - user-std/kami/src/lib.rs
  - user-std/kami/src/view.rs
  - user-std/kami/src/keys.rs
  - user-std/kami/src/runtime/batches.rs
  - user-std/kami/src/runtime/batches/clicks.rs
  - user-std/kami/src/runtime/batches/dialogs.rs
  - user-std/kami/src/runtime/batches/shown.rs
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
  - user-std/kami/src/runtime/draw.rs
  - user-std/kami/src/runtime/drag.rs
  - user-std/kami/src/runtime/lost.rs
  - user-std/kami/src/runtime/strip.rs
  - user-std/kami/src/runtime/strip/tests.rs
  - user-std/kami/tests/views.rs
  - user-std/sumi/src/clipboard.rs
  - user-std/sumi/src/clipboard/drag.rs
  - user-std/sumi-ui/src/lib.rs
  - user-std/sumi-window/src/hold.rs
  - user-std/sumi-window/src/strip.rs
  - user-std/windowd/src/keyboard.rs
---

# What a click or a key is for

Somebody clicks "Delete" beside an order, and the hand slips to a second click. The first one
took the order away, and the next order moved up to its place. Is that one deleted too? This page
says what your handlers get when clicks and keys come faster than pictures. It also says which
second click a key guards against, which one only a question or an undo does, and how to [let a press
count only for what the person saw](#count-a-press-only-for-what-the-person-saw).

You need a [Kami app](../README.md#open-your-first-project) and nothing else.

## What you can rely on

**Fast input does the same as slow input.** Several clicks and keys can come before the next
picture. Kami makes the window anew before each of them, if a state changed. So:

- **A handler has what the input before it left.** If somebody types a letter and clicks "Save"
  at once, the handler of "Save" has the letter, also if it got the text as a value when your
  function built the window.
- **A click is for the element that was at that point** before the first of these clicks and keys
  changed anything. If the element moved, it is pressed where it is now. If it is gone, nothing
  happens.
- **A click counts, whatever your app changes while the button is down.** Your app can show each piece of an
  answer as it comes, and "Stop" still works. The button has to be the same one at the release, in
  the window and not disabled. If it has moved, the person can let go on it or where it was, unless
  something else to press is there by then. Without a key, a button of another row with the same name
  passes for it. So **a button that deletes needs a key**, see [Give each row a
  key](#give-each-row-a-key). There are three exceptions. The click is lost if the person
  or the desktop changes only the size of the window meanwhile. A button for a command or with a
  menu does nothing if the focus moves, also if your app moves it. And a button with `.only_as_shown(...)`
  does nothing [if its version changes](#count-a-press-only-for-what-the-person-saw).
- **A click never turns back a checkbox** that your app has set while the button was down. The box
  stays as your app set it. The same goes for a button with `.pressed(...)`, also one for a command,
  and for the name of a column if your app has changed the order by that column in `.sorted(...)`.
  If a table has only `.on_sort(...)`, Kami does not know the order, and the click counts.
- **A click on a checkbox, a radio button or a tab is for one `State`.** If it is bound to another
  one by the release, such as that of the next order, nothing happens, with or without a key. So
  keep each `State`, and do not make a new one whenever the window is built. A click during which
  that happens is lost.
- **A key is for what has the focus** when it is its turn, also if that has only just come. So a letter
  right after **Tab** or a click is in the field that they lead to. If a text to read has the focus, a letter
  [goes back to the field](text-and-fields.md#type-on-after-a-click-on-a-text).
- **An accent is for the field where it was typed.** Alt+' and then "e" give "é". If the focus leaves
  the field in between, the accent is lost, also if the focus comes back. The next letter is a plain
  "e", in whichever field. The accent is lost too when a menu opens or closes, when the window is
  hidden, and when the person is asked about closing it.
- **What is typed after a copy, cut or paste comes after it.** See [Copy, cut and
  paste](#copy-cut-and-paste).

One thing works otherwise: **letters while a field opens**. If your app opens another field while
somebody types, such as the second box of a code, letters that come before the next picture can still
go to the first field. So use one field for the whole code. The same goes for a `Dialog` that opens
because of what somebody types.

## Give each row a key

Kami has to know which element is the same one as before. With a `.key(...)` it goes by that.
Without one it goes by the place, the kind and the label. All the "Delete" buttons of a list look
the same then, and the second click is for the next order.

The same can happen during one click. Somebody presses "Delete" of order 1042, and before they let
go that order leaves the list. Order 1043 moves up, with a "Delete" at the same place, and the
release deletes 1043.

So give a key to each row or group that stands for something, and always to one with a button that
deletes. A key is a number (`u64`), such as the id of an order. If your things have only names, give
each name a number when you first see it, and keep the two together. Do not take the place in the
list: it changes.

**A key does not guard against every double click.** It helps if the second click comes before
Kami has updated the window. An ordinary double click is often slower. Then the next order is
already there, and the second click deletes that one, with or without a key. If a wrong click does
harm, [ask first](#ask-before-something-is-lost) or offer an undo.

```rust
use kami::prelude::*;

fn orders(open: State<Vec<u64>>) -> Scene {
    Scene::new(move |_| {
        let row = |number: u64| {
            let all = open.clone();
            let delete = Button::new("Delete", move || {
                let others = all.get().into_iter().filter(|n| *n != number);
                all.set(others.collect())
            });
            // The number of the order is the key of its row.
            Row::new((Text::new(format!("Order {number}")), delete.key(1)))
                .grow(0)
                .key(number)
        };
        Scroll::new(open.get().into_iter().map(row).collect::<Vec<_>>())
    })
}
```

A test can click twice without a new picture. Leave out the `update` in between:

```rust
#[test]
fn a_quick_second_click_does_not_delete_the_next_order() {
    let open = State::new(vec![1042, 1043, 1044]);
    let mut scene = orders(open.clone());
    scene.update(400, 300, 1).unwrap();
    let first = scene.tree().bounds(scene.id(1).unwrap()).unwrap();
    for down in [true, false, true, false] {
        scene.pointer(first.x + 5, first.y + 5, false, down).unwrap();
    }
    assert_eq!(open.get(), [1043, 1044]);
}
```

Without `.key(number)` this test fails: only order 1044 is left.

- A key has to be unique among the children of one parent. In another row the same key is fine,
  as for the button here.
- **Never give the key of one thing to another.** For Kami it is the same one then, and a click on
  the old one presses the new one.
- **A button that can get into another row** when the window gets another size keeps its focus only with
  `.key_in_window(number)`. With `.key(...)` it is a new one there, and the next Return is for something
  else. With `.key_in_window` the element is the same one in the whole window, and a field keeps its caret
  too, also if it gets into a dialog. Only one element may have a number by this. A second one is an
  error, as two equal keys in one parent are. If you call both, the last one counts.
- An element with a key may change its label. A click on it still counts. If "Delete" becomes
  "Really delete?" under the same key, a fast double click confirms at once. So give the button
  that confirms another key.
- **A button that gets another meaning needs another key.** "Stop (3 s)" may count down to "Stop
  (2 s)" under one key, and a click that began before counts. If "Stop" becomes "Delete" under the
  same key while the mouse button is down, the release deletes. Without a key, a button with another
  name is another one, and that click does nothing.
- The rows of a `FileTree` have ids for this, see [Keep the place](long-windows.md#keep-the-place),
  and those of a `Table` have [keys](table.md#a-table-that-works).

## Ask before something is lost

A second **Return** can come before the person has seen your next prompt. It presses what has the
focus there. A second click can come just as fast, or a little later. So do three things:

1. **Give the focus to the button that does no harm.** In a `Dialog` put it first, or give it
   `.autofocus(true)`.
2. **Give each prompt a key of its own.** Otherwise the next prompt is the same one for Kami, and
   the focus stays where it was, maybe on "Discard".
3. **Do not put the button that destroys at the same place in the next prompt**, or where the one
   that asked was. The focus and the key do not help against a second click that comes after the
   new prompt is there.

```rust
use kami::{keys, prelude::*};

fn closing(unsaved: State<Vec<(u64, String)>>) -> Scene {
    Scene::new(move |_| {
        let all = unsaved.get();
        let Some((id, name)) = all.first() else {
            return Text::new("Nothing left to save");
        };
        let (left, rest) = (unsaved.clone(), all[1..].to_vec());
        Column::new(
            Row::new((
                Text::new(format!("Save \"{name}\" before closing?")),
                Button::new("Discard", move || left.set(rest.clone())).key(1),
                Button::new("Cancel", || { /* close nothing */ }).key(2).autofocus(true),
            ))
            // Each file has a prompt of its own.
            .key(*id),
        )
    })
}

#[test]
fn a_quick_second_return_discards_one_file() {
    let unsaved = State::new(vec![(7, "one".into()), (8, "two".into())]);
    let mut scene = closing(unsaved.clone());
    scene.update(400, 300, 1).unwrap();
    scene.focus(scene.id(1).unwrap()).unwrap();
    for _ in 0..2 {
        scene.key(keys::RETURN, 0, false);
    }
    assert_eq!(unsaved.get().len(), 1);
}
```

Without `.key(*id)` both files are gone. This example shows the first two points only: "Discard"
is at the same place each time, so an ordinary double click on it discards both files. For several
files, ask once for all of them, such as "Discard 2 files?", or show the next prompt at another
place.

### Ask in a `Dialog`

If the rest of the window stays in view, put the question in a `Dialog`. As long as it is in the
window, nothing behind it can be used:

```rust
use kami::{keys, prelude::*};

fn orders_that_ask(open: State<Vec<u64>>, asks: State<Option<u64>>) -> Scene {
    Scene::new(move |_| {
        let row = |number: u64| {
            let asks = asks.clone();
            let delete = Button::new("Delete", move || asks.set(Some(number)));
            Row::new((Text::new(format!("Order {number}")), delete.key(1)))
                .grow(0)
                .key(number)
        };
        let rows = Scroll::new(open.get().into_iter().map(row).collect::<Vec<_>>());
        let mut all = vec![rows];
        if let Some(number) = asks.get() {
            let (left, done, keep) = (open.clone(), asks.clone(), asks.clone());
            let delete = move || {
                let others = left.get().into_iter().filter(|n| *n != number);
                left.set(others.collect());
                done.set(None)
            };
            let answers = Row::new((
                Button::new("Keep", move || keep.set(None)),
                Text::new("").grow(1),
                // Not where a row has its button.
                Button::new("Delete it", delete),
            ));
            let ask = Dialog::new((Text::new(format!("Delete order {number}?")), answers));
            all.push(ask.label("Delete").key(number).grow(0))
        }
        Column::new(all)
    })
}

#[test]
fn a_double_click_and_return_delete_nothing() {
    // Ten orders fit in the window. The dialog opens over the lower ones.
    for number in 1041..=1050 {
        // All before the next picture, and with a picture after each.
        for slow in [false, true] {
            let (open, asks) = (State::new((1041..=1060).collect()), State::new(None));
            let mut scene = orders_that_ask(open.clone(), asks.clone());
            scene.update(400, 300, 1).unwrap();
            let place = |key| scene.tree().bounds(scene.id(key).unwrap()).unwrap();
            let (x, y) = (place(1).x + 5, place(number).y + 5);
            for down in [true, false, true, false] {
                scene.pointer(x, y, false, down).unwrap();
                if slow {
                    scene.update(400, 300, 1).unwrap();
                }
            }
            assert_eq!(asks.get(), Some(number));
            scene.key(keys::RETURN, 0, false); // for "Keep"
            assert_eq!((open.get().len(), asks.get()), (20, None));
        }
    }
}
```

If the person is typing a password when it opens, the `Dialog` takes no key at first. See [when a
dialog opens over a
password](text-and-fields.md#when-a-password-goes-away-or-a-dialog-opens-over-it).

**What you do yourself:**

- Give it a `.key(...)`, and another one for another question. Without one, it counts as a new
  dialog if your app adds or removes an element before it in the same parent, such as when
  background work ends. Then the focus starts anew, and [keys and clicks that
  waited](#copy-cut-and-paste) are lost.
- Close it. No key does that, not even Escape. Leave the `Dialog` out of the window.
- Keep in the state what the question is about, here the number, and not "what is selected". An
  exported action or your own background work can change that while the dialog is open.
- Give it room. It stands in the layout like a `Column` and does not float. Below the edge of a
  small window it still has all the input, but nobody sees it. So put it below a `Scroll` with the
  rest, as here, and give it `.grow(0)`. Not inside that `Scroll`: the wheel and **Page Down** do
  not move it while the dialog is open.
- Mind where it opens. It can come up under the pointer, and then a second click that comes after
  its picture is for what is there. So the third rule above holds here too. Here "Delete it" is at
  the right, where no row has a button in a window of ordinary width.

`.label("Delete")` is the name of the dialog for a reader. It is not shown.

**What it holds back.** No click, wheel, key, shortcut or command reaches what is behind, and no
text that is dropped on the window. This is so at once, also for clicks and keys that come before
the first picture of the dialog, except for letters that somebody is typing in a field, [see
above](#what-you-can-rely-on). A dialog that wants a shortcut, such as Ctrl+S, takes the command
itself with `.on_command(...)`.

**The focus** goes to the element in it with `.autofocus(true)`, or else to the first one that takes
it. When the dialog is gone, the focus goes back to where it was, if that is still there.
`Scene::focus` on something behind it returns an error.

**Several dialogs.** The last one in the window has the input. Each window is on its own: a dialog
does not hold back the other windows of your app.

**Files do not come either** while a dialog is open in the main window. Super+O does nothing, and a
file that the desktop brings is refused. If the person was already picking a file when the dialog
opened, that file is dropped, and neither the person nor your app is told. The file that your app
was started to open does come: Kami gives it to `on_document` before it makes the first window.

**What still works:**

- Super+S. It calls `App::on_export`, so that your app can save as an answer to its own question.
  Return `None` there if it should not. A button in the dialog can [offer a file](#let-a-button-save-a-file) too.
- Closing the window and logging out. They ask `App::can_close` or `App::on_close`.
- A call of an exported action. It runs in your app, whatever the window shows.

## Count a press only for what the person saw

A press is for what a button does by now, also if the picture that shows this is still on its way. That is
right for most buttons, as whoever types fast does not wait for pictures. It is wrong where a press sends or
deletes **what the window shows**. An address can change while the finger is on Return, and then the letter
goes to somebody whom the person has not read. Three calls on the button prevent that:

| Call | A press counts only if |
| --- | --- |
| `.only_as_shown(version)` | The picture on the screen showed the button with the version that it has now |
| `.only_with_in_view([key, …])` | Each element with one of these keys was whole in view, and not cut off or scrolled away |
| `.only_after_seeing(key, time)` | The element with this key had been whole in view for that long, with the version that it has now |

A press is Return, Space or a click on that element. One that does not count does nothing, and
`.on_key(...)` does not hear of it. All other keys go on, and so does text. So a field can have the
three calls too, if Return in it sends. For a click the version has to be the same, and all has to be in
view, up to the release.

Here the button sends only to a name that was whole in view for half a second:

```rust
use kami::{Canvas, Format, keys, prelude::*};
use std::time::Duration;

const WARNING: u64 = 1;
const SEND: u64 = 2;

/// The number beside the name goes up with each change.
fn sending(to: State<(u64, String)>, sent: State<Vec<String>>) -> Scene {
    Scene::new(move |_| {
        let ((version, name), all) = (to.get(), sent.clone());
        let warning = Text::new(format!("This goes to {name}."));
        let send = Button::new("Send", move || all.update(|all| all.push(name.clone())));
        Column::new((
            send.key(SEND)
                .autofocus(true)
                .only_with_in_view([WARNING])
                .only_after_seeing(WARNING, Duration::from_millis(500)),
            // Another text is another version, and the half second begins anew.
            warning.key(WARNING).only_as_shown(version),
        ))
    })
}

/// Puts a picture on the screen at this time, and presses Return so much later.
fn press(scene: &mut Scene, high: u32, shown: u64, later: u64) {
    let mut pixels = vec![0; 300 * high as usize];
    let mut canvas = Canvas::new(&mut pixels, 300, high, 300, 1, Format::Opaque).unwrap();
    scene.update(300, high, 1).unwrap();
    scene.set_time(Duration::from_millis(shown));
    scene.paint(&mut canvas, true).unwrap();
    scene.set_time(Duration::from_millis(shown + later));
    scene.key(keys::RETURN, 0, false);
}

#[test]
fn it_goes_only_to_the_name_that_was_there_long_enough() {
    let (to, sent) = (State::new((1, "Ada".to_string())), State::new(vec![]));
    let mut scene = sending(to.clone(), sent.clone());
    // The window has room for the button, but not for all of the warning.
    press(&mut scene, 30, 1000, 900);
    assert!(sent.get().is_empty());
    // Now it has, and the half second begins.
    press(&mut scene, 100, 2000, 499);
    assert!(sent.get().is_empty());
    press(&mut scene, 100, 3000, 0);
    assert_eq!(sent.get(), ["Ada"]);
    // The name changes, and Return comes before the picture, and then too early.
    to.set((2, "Everyone".to_string()));
    scene.key(keys::RETURN, 0, false);
    press(&mut scene, 100, 4000, 499);
    assert_eq!(sent.get(), ["Ada"]);
    press(&mut scene, 100, 5000, 0);
    assert_eq!(sent.get(), ["Ada", "Everyone"]);
}
```

The button needs no version of its own here: it waits for the warning, and that has one. If you leave out
`.only_after_seeing(...)`, give the button `.only_as_shown(version)`.

- **The version is a number that you choose.** Give another one whenever something changes that the person
  has to know before they press, wherever in the window that is.
- **`only_after_seeing` needs a version on the element that it waits for.** Without one, or if no such
  element is in the window, no press counts. You can call it several times, and then all of them count.
- **Give the keys numbers that nothing else in the window has.** Kami looks for them in the whole window. If
  two elements have the same one, both have to be in view, and for long enough.
- **Kami does not tell the person why nothing happens.** Make sure that all of it has room, or say what to
  do. An element that is higher than the window is never whole in view.
- **The time of an element begins when all of it is in view.** If a part of it is scrolled away or cut off,
  the time is over, and it begins anew when all of it is back. Use `only_with_in_view` too if the button can
  be clicked: only that also looks whether all of it is still in view at the release.
- **A press that comes too early does not make the wait longer.** The time begins when your app hears that
  the picture is on the screen. The desktop says when the press was, so a slow app never makes a wait
  shorter.
- **They do not cover everything**: not `.on_point(...)`, a row of a list or a table, nor the same command
  by a shortcut or a menu. Kami also does not know what other windows cover, or what is beyond the edge of
  the screen.

**In a test** nothing counts before `Scene::paint` has made a picture. For `only_after_seeing` say with
`Scene::set_time` what time it is, before you paint and before you press. The other calls need no time.

### When the keys come to a button by themselves

The person presses Return on "Stop". The work has just ended, "Stop" is gone, and the focus is on
"Send", because an element with `.autofocus(true)` also gets it when nothing else has it any more. The
version of "Send" can still be the one on the screen, and its text too. So none of the three calls
helps. `.on_unasked_focus(...)` tells you that the focus came and that the person has not put it there.
Then let the first Return only say what the next one does:

```rust
use kami::{keys, prelude::*};

fn stop_and_send(runs: State<bool>, asks: State<bool>, sent: State<u32>) -> Scene {
    Scene::new(move |_| {
        let (warned, came, all) = (asks.clone(), asks.clone(), sent.clone());
        let name = if asks.get() { "Press again to send" } else { "Send" };
        let send = Button::new(name, move || match warned.get() {
            true => warned.set(false),
            false => all.set(all.get() + 1),
        });
        let send = send.key(1).autofocus(true).on_unasked_focus(move |its| {
            // When the window opens, nothing had the focus before. "Stop" has a key, so it is told.
            if its.from.is_some() {
                came.set(true)
            }
        });
        let mut buttons = vec![send];
        if runs.get() {
            let runs = runs.clone();
            buttons.push(Button::new("Stop", move || runs.set(false)).key(2));
        }
        Row::new(buttons)
    })
}

#[test]
fn a_return_for_stop_sends_nothing() {
    let (runs, asks, sent) = (State::new(true), State::new(false), State::new(0));
    let mut scene = stop_and_send(runs.clone(), asks.clone(), sent.clone());
    scene.update(300, 200, 1).unwrap();
    scene.key(keys::TAB, 0, false);
    assert_eq!(scene.focused(), scene.id(2));
    // The work ends by itself, and then comes the Return for "Stop".
    runs.set(false);
    scene.key(keys::RETURN, 0, false);
    assert_eq!((scene.focused(), sent.get()), (scene.id(1), 0));
    scene.key(keys::RETURN, 0, false);
    assert_eq!(sent.get(), 1);
}
```

Kami calls it when the element gets the focus and

- what had the focus is gone, takes it no more, or is behind a dialog;
- a dialog has ended and gives the focus back;
- the person pressed **Tab** or clicked, but the picture on the screen did not show the element with its
  version yet. They wanted to get to what was there before.

It also comes when a menu of the element closes and the person did not close it, when the window opens, and
when your app takes away what had the focus in answer to a press. **Tab**, a click and `Scene::focus`
do not call it otherwise.

`Unasked` says two things. `from` is the key of what had the focus before. It is `None` if nothing had it, and
also if that had no key. So **give a key to everything that can have the focus**, or the example above does
not warn after it.
`clicked` is true if it went away by the person's own click on it. They saw that, so you may count their
next Return.

If your handler sets a `State` that the window shows, the next key already finds the window with it.

## Names for the keys

`kami::keys` has names for the letters, the digits, F1 to F12, the arrows and the other keys that
Kami uses, and for the modifiers `SHIFT`, `CTRL`, `ALT` and `SUPER`. They are for `Scene::key`,
`.on_key(...)` and `Shortcut`:

```rust
use kami::{Shortcut, keys};

const SAVE_AS: Shortcut = Shortcut { key: keys::S, modifiers: keys::CTRL | keys::SHIFT };
```

A menu shows the shortcut of a command only if it is Ctrl with a letter, so not this one.

A shortcut needs **Ctrl**, alone or with other modifiers. For another key use `.on_key(...)`.

**A key is a place on the keyboard.** A letter or a digit is named after what its key gives with the
US layout. With another one, such as US Dvorak, that place may give another letter. There a shortcut
with `keys::S` is at the letter O, and the menu still says Ctrl+S. What a person writes comes by
`.on_text(...)`.

## Copy, cut and paste

**You need no code for this.** The clipboard belongs to the desktop, and its answer takes a moment.
After Super+C, Super+X or Super+V, Kami keeps back the keys and clicks that follow until the answer
is there. So "Super+V, Return" sends the pasted text, a letter after Super+X comes after the cut,
and two fast pastes both arrive. Meanwhile your window is still drawn, and background work goes on.

- **A click that waits** is for what the person saw when it came.
- **Closing the window waits too.** So `App::can_close` and `App::on_close` find the pasted text, if
  it comes in time. When the app is asked to quit or the session to end, nothing waits: the keys go
  on and the paste is lost.
- **It has an end.** Kami waits for 2 seconds from the press of Super+C, Super+X or Super+V, and not
  for more than 64 keys and clicks. Then these go on without the answer, see below for a paste. A
  text that comes later is inserted only if nobody has pressed a key or a button after the Super+V.

There are three cases in which **what was pressed is lost**:

- **A paste got no text**, as the desktop refused it or did not answer in time. Then a Return, a
  shortcut or a click on a button does nothing until half a second (500 ms) after your window has
  shown the field without the text. A key that is still held down then does nothing until it is
  pressed anew. So no form is sent without the text. Letters, Tab, Backspace and the arrow keys go
  on in the field, and so does a click into a field. In a `Drawing` with `.on_text(...)` the same
  keys and clicks go on. On a text to read or an area only Tab goes on, and letters, which go to the
  field. Your `.on_key(...)` there hears nothing but Tab. The person sees what is missing and pastes
  again, or presses Return again.
- **A `Dialog` opens in the meantime.** Keys and clicks that waited do nothing if it is open at their
  turn, neither to the dialog nor to what is behind it. The person had not seen the question. So a
  Return that was meant for a form does not press "Delete it". This holds after a copy, a cut and a
  paste.
- **Your app has agreed that the session ends**, as at a logout. Then its window does not change any
  more.

This section is about the main window. The other windows of your app do not reach the desktop's
clipboard. A Super+V there gets no text, so it is a lost paste as above: a Return right behind it
does nothing. In a field, Ctrl+C, Ctrl+X, Ctrl+V and the same commands in a menu or a tool bar use a
clipboard of that window alone, which answers at once.

## What Kami drops

**A copy, cut or paste** (Super+C, Super+X, Super+V) is not done if

- the desktop refuses it;
- a menu is open;
- the window loses the focus before the desktop has checked it;
- it still waits for the one before it when its 2 seconds end, or when more than 64 keys and clicks
  have come after it;
- it still waits for the one before it when the window is hidden or gets another document, the app
  is asked to quit, or the session to end.

**The text of a paste** is lost if one of these happens before it comes:

- The wait has ended, and somebody has pressed a key or a button after the Super+V.
- The window loses the focus, is hidden or gets another document.
- The app is asked to quit, or the session to end.
- The focus goes to another element, such as in a dialog that opens.
- In anything but a field, such as a `Drawing` or a `Table`: a state changes and the window is built
  anew. It can show something else then.

**The removal after a cut** is not done in the same cases, or if something else is selected by then.
The text then stays in the window, and can be on the clipboard all the same.

**Super+O, Super+S, a drag of text, and another window or a file for which a click or a key asks** are lost if
another key or click comes before Kami has asked the desktop. After a copy, cut or paste these wait
too, so there is more time for that.

**Another window** (`App::additional_window`) opens only for a press in the main window. Call
`WindowRequest::open` in what the press runs, such as the handler of a button or a command. The
desktop accepts these presses for it:

- **Return** and the left mouse button, both without Ctrl, Shift, Alt or Super;
- **Super+O**, unless Kami has opened the document picker with it.

It is the same for a file that a button saves, but with Super+S instead of Super+O, see
[below](#let-a-button-save-a-file).

So Space on a button, or any other shortcut, opens no window. A request that no input made, such as
one from background work that ends, is dropped, also if somebody presses something right after it. One
press opens at most one window or saves at most one file, never both. The request is lost too if one of these happens before Kami has asked
the desktop:

- Another key or click comes.
- Somebody closes the window, or it loses the focus or is hidden.
- The app is ready to end.
- The press starts a drag.
- 2 seconds have passed since the press, such as when the mouse button was down for so long.

A press that waits behind a copy, a cut or a paste also opens no window if, while it waits, the window
gets another document, the app is asked to quit, or the session to end. Nor does one that does nothing
because it came behind a paste that got no text, see above. Later input opens no window with it either,
such as the release of a button that was pressed before the paste.

**Text that is dropped on the window** is lost if one of these happens before it comes:

- A state changes and the window is built anew.
- A menu opens.
- A key press or a click comes to this window.
- The window gets or loses the focus. Which of its elements has the focus does not matter.

Your app is not told when a copy, cut or paste is lost. **The person is**, and you need no code for
it. Kami shows a strip over the edge of your window: "Nothing was pasted. Press Super+V again." or
"Nothing was copied." You cannot switch it off or change its words.

- It moves nothing in your window. It is at the bottom, or at the top if it would cover the element with
  the focus, a dialog, an open menu, or something that [a press waits
  for](#count-a-press-only-for-what-the-person-saw): an element with a version, or one that is named in
  `only_with_in_view` or `only_after_seeing`.
- It covers a `Paragraph` with the focus only if there is no other place, as that is only read.
- It stays for two seconds. A click on it takes it away, and does nothing to what is under it. Keys and
  other clicks do their own work and leave it there.
- It is in the [description of your window](describing-your-window.md#told-without-your-help), also
  after a paste into a password field or a private part.
- If there is no room at either edge, there is no strip, and the person is not told. That is so, for
  example, when the element with the focus reaches both edges, such as a list, a table or a `Drawing`
  that fills the window. Leave some room beside such an element, for example for a line that says how
  many items or words there are. An open dialog or menu counts in the same way, and so does what a press
  waits for. Of each only the part counts that is in view.

Two kinds of click do nothing either:

- A click in a menu that opened or changed after the first of these clicks and keys.
- A click on a button of a tool bar or a menu bar, if the focus moved between the press and the
  release. Its commands are for what has the focus.

## Let a button save a file

Super+S asks your app for a file with `App::on_export`. A button can do the same with an `ExportRequest`. Give the
app one, and call `ask` with a clone of it in the handler of the button:

```rust
use kami::{Export, ExportRequest, prelude::*};

fn orders() -> App {
    let (saves, said) = (ExportRequest::default(), State::new("Not saved yet"));
    let request = saves.clone();
    App::new("Orders")
        .exports(saves)
        .window("Orders", move |_| {
            let (request, told) = (request.clone(), said.clone());
            let save = move || {
                told.set("Saving…");
                let told = told.clone();
                request.ask(Export {
                    name: "orders.csv".into(),
                    bytes: b"order,total\n1044,60\n".to_vec(),
                    completed: Box::new(move |saved| {
                        told.set(if saved { "Saved" } else { "Not confirmed. Look in your documents" })
                    }),
                })
            };
            Column::new((Button::new("Save as a table", save), Text::new(said.get())))
        })
}

fn main() -> kami::Result<()> {
    let mut app = orders();
    assert!(app.scene().is_some());
    if cfg!(target_os = "sumi") {
        app.run()
    } else {
        assert!(matches!(app.run(), Err(kami::Error::Host)));
        Ok(())
    }
}
```

On the host this checks the window and the expected `Error::Host`. Run the app in Sumi to try the button.
Click it and Sumi asks if the app may save the file in your documents. Nothing is written before the person has
said yes there. The app never learns what the person chose, only whether the file was saved.

**It needs a real press.** The desktop accepts a plain **Return**, a plain click with the left mouse button, and
**Super+S** if `on_export` has offered nothing for it. All that [ends a request for another window](#what-kami-drops)
ends this one too. So nothing is saved for

- **Space** on the button. Tell people to press Return;
- a key that is held down, as only its first press counts;
- a press behind a paste that got no text;
- a job that ends, also if it began with a press. Let the job make the text, show it, and save it with the
  next press.

**`completed` is always called, once.** `true` means that the file is there. `false` means that nobody has confirmed
it: mostly nothing was saved, but the answer can also have been lost. So keep what you have, and let the person look
before you offer it again.

**While an app holds the request, the callback runs after `ask` returns.** So you can set "Saving…" before `ask` or after it, and call `ask` in
`State::update` or with a `RefCell` borrowed. If there is no press that could still save the file, `completed` gets
`false` a moment later. It gets `false` as well if the desktop is still asking about another file or a document to
open, or if your app ends first. If no app holds the request, `ask` itself calls it with `false`.

**The name** has 1 to 56 ASCII characters: letters, digits, signs and spaces, but no `/` and no `\`, no dot at the
start, and no space at the start or the end. The file has at most 96 KiB. With anything else `completed` gets `false`, and the person sees no question.

## Limits

What this page promises about fast clicks holds for those that come together, before Kami updates
the window. A click whose press comes later is for the button that is at that point by then:

- also if the button came there a moment before, as with an ordinary double click;
- also if the picture that shows it there is still on the way. If there is no memory for the
  picture, this can last longer.

Whether a checkbox or a button is on counts as it is when the press has its turn. If your app has
just turned it on, and no picture has shown that yet, a click turns it off again.

Only the rows of a `FileTree` or a `Table` go by the picture on the screen, and elements that [ask for
it](#count-a-press-only-for-what-the-person-saw). So ask before you destroy something that cannot be brought
back, or offer an undo.

## Related pages

- [Show rows in a table](table.md)
- [Let people select and copy text](text-and-fields.md)
- [Scroll, and show thousands of elements](long-windows.md)
- [Do slow work without stopping your window](background-work.md), so that clicks and keys go on
- [Which row a click is for](../../internals/kami/rows-and-clicks.md), for how this works
- [Build a Kami form](../../desktop.md#build-a-kami-form)
