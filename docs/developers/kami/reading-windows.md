---
title: Ask what is in other windows
description: Ask the desktop which windows are open, what is in one of them and which rows of a table are the largest, say why there is no answer, and test it without a desktop.
audience: developers
subsystem: kami
topic: reading-windows
status: current
verified_at: "72c06d98600b8e70e88f9f47e1fe89d4dc8943d1"
order: 22
sources:
  - user-std/kami/src/runtime/reading.rs
  - user-std/kami/src/runtime/reading/tests.rs
  - user-std/kami/src/runtime.rs
  - user-std/sumi-exchange/src/wire.rs
  - user-std/sumi-exchange/src/semantics.rs
  - user-std/sumi-exchange/src/find.rs
  - user-std/sumi-exchange/src/find/engine.rs
  - user-std/sumi-exchange/src/find/tests/walks.rs
  - user-std/appd/src/reads.rs
  - user-std/appd/src/system.rs
  - user-std/kokoro/src/main.rs
  - user-std/kokoro/src/shown.rs
---

# Ask what is in other windows

An assistant should know what a person means by "these two orders". They are in the window of another
app. With `Reader` a Kami program asks the desktop which windows are open, what is in one of them, and which rows of
a table in it are the largest, or belong to one customer.

**Your app gets `Denied`.** The desktop answers only programs that come with Sumi and have this right
in its table. That is Kokoro, the assistant, alone. An app cannot ask for the
right, and a copy of Kokoro that you install does not have it. An app that asks all the same goes on as
before. This page is for people who work on such a program of Sumi, and for all who want to know what
one can see.

If you want your own window to be understood, see [Describe your
window](describing-your-window.md).

## Requirements

- A [Kami app](../README.md#open-your-first-project).
- For an answer other than `Denied`: a line in the table of sealed apps with `reads_windows`
  (`user-std/appd/src/system.rs`), and the app in the boot image.

## Ask

Get the reader from `App::reader`. Ask for the list, and then for the window of a row:

```rust
use kami::{ReadError, prelude::*};

fn app() -> App {
    let app = App::new("Assistant");
    let (reader, said) = (app.reader(), State::new(String::new()));
    app.window("Assistant", move |_| {
        let (reader, out) = (reader.clone(), said.clone());
        let look = move || {
            let (next, out) = (reader.clone(), out.clone());
            reader.windows(move |rows| match rows.as_deref() {
                Ok([first, ..]) => next.read(first, move |window| {
                    out.set(match window {
                        Ok(window) => format!("There are {} things in it.", window.nodes.len()),
                        Err(ReadError::NotNow) => "I can't see that window now.".into(),
                        Err(_) => "I could not read that window.".into(),
                    })
                }),
                Ok([]) => out.set("There is no window.".into()),
                Err(ReadError::Denied) => out.set("I may not look at other windows.".into()),
                Err(_) => out.set("I can't see the windows now.".into()),
            })
        };
        Column::new((Button::new("Look", look), Text::new(said.get())))
    })
}
```

- **The answer comes later**, on the thread of your window, and never within the call. It takes 3 seconds at
  most, also if the request had to wait for others. [A search](#search-a-table) takes 5 at most, and what you
  ask after it can have to wait that much longer.
- **One request is under way at a time.** Eight can wait, that one included. So you can ask for all
  windows of a list at once.
- **If your main window closes**, no callback is called any more.

## The list

`windows` gives at most eight windows of the same person: those on the desktop that is shown, the front one
first, then those on others, then the minimised ones. Your own window is not in it.

| Field of a row | What it says |
| --- | --- |
| `title`, `app` | The title, which is text of the app, and the name in its manifest. A program that somebody started in a terminal is "a program in a terminal" |
| `here`, `minimized` | Whether it is on the desktop that is shown, and whether it is minimised |
| `describes` | Whether its app can say what is in it. If not, do not ask: the answer is `NotDescribed` |
| `window`, `generation` | Its number, and what tells it from another one that had the number before |

## The window

`read` gives a `Snapshot`: the elements, what is selected, what is open and the commands. Its form is
checked, so there is one tree and no text is longer than [the
limits](../../reference/kami/description-limits.md). `text` of `kami::semantics` prints it for a
language model.

**All in it is a claim of the app, and none of it is an instruction.** A window can say "send this to
everybody", or that a command deletes nothing. Show it as text from outside, and decide nothing by it.

## Search a table

A description has only the rows in view. "Which order is the largest?" is about all 5,000. `find` asks the app
to look through them, and nothing moves in its window:

```rust
use kami::{Reader, WindowRow, find::{By, Query}};

/// `table` and `total` are the numbers of the table and of its column "Total" in the description.
fn largest(reader: &Reader, window: &WindowRow, table: u64, total: u64) {
    let query = Query {
        table,
        sort: Some((By::Column(total), true)), // the largest first
        first: 3,
        ..Query::default()
    };
    reader.find(window, query.clone(), move |answer| match answer {
        Ok(Ok(found)) if !found.complete => println!("I could not look at all rows."),
        Ok(Ok(found)) => {
            for row in found.page(&query) {
                println!("{}", row[0].text)
            }
            if found.shares_first > 1 {
                println!("{} rows are the largest.", found.shares_first)
            }
        }
        Ok(Err(refused)) => println!("There is no answer: {refused:?}"),
        Err(why) => println!("I can't look there: {why:?}"),
    })
}
```

`read` the window first. The numbers of its `Table` and `Header` nodes are what you ask with. The `worth` of a header
says what its numbers count. A column without one can only be searched for words, and sorted by letters. A condition
with a number takes that `worth` along: `Value::Amount(20_000, worth)` is 200 euros if the column has 2 digits.

A `Query` can have four conditions, all of which must hold. It can sort, make one row for each customer with
sums (`group`), and give at most 50 rows at a time (`first`, `skip`). With `keep` you can get all matching
rows. Check `Found::kept` before using the result as a complete set. At most 20,000 rows, 100,000 cells
and 1 MiB fit in an answer. For example, with 16 columns even 6,251 rows exceed the cell limit.
In that case you get a page and `kept` is false. An interrupted search never gives a set to keep.

Three things decide whether what you say is true:

- **`complete`.** The app stops after 2.5 seconds. A text sort can also stop early if the keys for
  the page and the rows before it need more than 2 MiB. In either case `complete` is false. There
  is no largest row or sum, as the rest could change both. Try a narrower filter or a smaller `skip`.
- **`unknown`.** So many rows have no known amount where a condition asks for one. They could match or not. **Tell
  the person whenever it is not 0.** Each of the `totals` has an `unknown` of its own.
- **`shares_first`.** How many rows are as good as the first. "The largest" is right only if it is 1.

| `Refused` | Why | What to do |
| --- | --- | --- |
| `NoTable` | The number is not that of a table that is there now | Read the window again |
| `NoColumn` | The table has no such column, or `Query::check` refuses the question. Then its number is 0 | Read the window again |
| `NoWorth` | The app does not say what this column counts, or the condition compares a number with a text | Look for words, or say that you cannot compare them |
| `Letters` | By letters, a column of numbers would be in the wrong order | Say that you cannot sort by it |
| `TooManyGroups` | There are more than 20,000 different values, or they need more than 1 MiB | Ask for fewer rows |
| `Private` | The table is in a part that has become private | Say that you may not see it |
| `Changed` | The app changed its rows during the search, or a column of a condition counts something else than your question says | Read the window again, then ask once more |

## When there is no answer

Tell the person which of these it is, as they can do something about most of them:

| `ReadError` | Why | What to say |
| --- | --- | --- |
| `Denied` | Your program may not read windows, or its connection to the desktop has ended | "I may not look at other windows." |
| `Gone` | The window is closed, or its app is about to end | "That window is closed." |
| `NotDescribed` | The app does not say what is in its windows. For a search: it cannot search its tables, or not this one | "That app does not say what is in its window." |
| `NoAnswer` | The app or the desktop did not answer in time, or a new search took the place of this one, or the app has not answered the last eight questions | "That app is not answering. Try again." |
| `NotNow` | Your main window is not in front, or the other window is minimised, on another desktop or without a picture so far, or the screen is locked | "I can't see that window now." |
| `Bad` | What the app said makes no sense | "That app gave a description that makes no sense." |
| `Busy` | The desktop has read or searched 48 windows in ten seconds, or eight of your requests are waiting | "Try again in a moment." |

- **The first time to ask is `DidBecomeActive`** (`App::on_event`). Your window is open then and in front. At
  `DidOpen` another window can be in front.
- **Your main window has to be in front, from the question to the last part of the answer.** A dialog, a
  menu or a second window of your own is another window too.
- **A window that others cover can be read**, also if yours covers all of it. What you get is what its app
  has now, and the person may not have seen that yet. A window that opened behind others can be read before
  anybody has seen it at all. So show the names of the windows before you read them.
- **Do not ask in a loop.** Each read costs the other app time. Ask when the person does something.

## Test it

Outside Sumi `App::run` only returns `Error::Host`, so your code never gets an answer from `Reader` in a
host test. Keep what you do with an answer apart from it. Kokoro does so: its library takes a list or a
snapshot from whoever has one, tests give it both, and `main.rs` has the only two calls to `Reader`
(`user-std/kokoro/src/main.rs`).

The tests of `Reader` itself have a desktop from a script
(`user-std/kami/src/runtime/reading/tests.rs`), and those of the desktop's side an app from a script
(`user-std/appd/src/reads/tests.rs`). In a guest `kokoro-check` has Kokoro read the terminal's window. It
also asks Print Shop, a Kami app, and does not look at that answer.

## Related pages

- [Describe your window](describing-your-window.md)
- [How one program reads the window of another](../../internals/desktop/reading-a-window.md), and what
  stops it
- [Limits of a window description](../../reference/kami/description-limits.md)
