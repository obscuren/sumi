---
title: Do slow work without stopping your window
description: Hand a slow job to a second thread, take its result or its pieces back into the window, count the seconds meanwhile, and know when it ends and when it does not.
audience: developers
subsystem: kami
topic: background-work
status: current
verified_at: "b6dcf4fc6dd4e3b9fba0e2bad595c80c05777a2f"
order: 35
sources:
  - user-std/kami/src/runtime/background.rs
  - user-std/kami/src/runtime.rs
  - user-std/kami/src/runtime/line.rs
  - user-std/kami/src/runtime/ticking.rs
  - user-std/appd/src/guest.rs
  - apps/Edit/src/main.rs
---

# Do slow work without stopping your window

A handler that reads a large file takes seconds. Until it is done, your window draws nothing and takes
no click. So give such work to `Background`. It runs in a second thread, and its result comes
back to the thread of your window, the UI thread.

You need a [Kami app](../README.md#open-your-first-project).

## Show the result piece by piece

This app shows a long text, such as a manual. `read` gives one part of it after the other, with its line
breaks, and `None` after the last. The first parts are in the window while the rest is still being read:

```rust
use kami::{Background, prelude::*};

fn app(read: fn(usize) -> Option<String>) -> App {
    let (wanted, manual) = (State::new(false), State::new(String::new()));
    let (ask, shown) = (wanted.clone(), manual.clone());
    App::new("Manual")
        .on_background(move || {
            if !wanted.get() {
                return None;
            }
            wanted.set(false);
            manual.set(String::new());
            let (more, failed) = (manual.clone(), manual.clone());
            let work = move |pieces: &kami::Pieces<String>| {
                for part in (0..).map_while(read) {
                    if !pieces.send(part) {
                        return;
                    }
                }
            };
            let each = move |part: String| more.update(|all| all.push_str(&part));
            let done = move |started: bool| {
                if !started {
                    failed.set("The manual cannot be read now. Try again.".into());
                }
            };
            Some(Background::pieces(work, each, done))
        })
        .window("Manual", move |_| {
            let ask = ask.clone();
            Column::new((
                Button::new("Read the manual", move || ask.set(true)),
                Scroll::new(Paragraph::new(shown.get()).label("Manual")).key(1),
            ))
        })
}
```

1. The button only notes that there is something to do.
2. Kami calls the function in `on_background` between two rounds of input. It returns the job, or `None`
   if there is nothing to do. Take the note back there, or the same job starts again and again.
3. **`work`** runs in the other thread. `send` hands over one piece.
4. **`each`** gets every piece, in the order in which it was sent. **`done`** comes once, after the last
   piece. Both run on the UI thread, so they can change a `State`. Keep them short.

If you need only the whole result, use `Background::new(work, complete)`. `complete` gets
`Some` with what `work` returns.

If the work can fail, send a `Result`, or return one with `Background::new`. `done` does not say whether
the work succeeded, only whether it could start.

A `Paragraph` shows [at most 256 KiB](long-windows.md#show-a-long-text). Rows, such as 5,000 orders,
belong in a `FileTree` or a [`Table`](table.md). Then let `each` add a row.

## Count the seconds

If a job sends nothing for a while, the window should show that something still happens. `on_tick` calls you
again after the time that you return, also if nothing comes in:

```rust
use kami::prelude::*;
use std::time::{Duration, Instant};

/// Counts since when the job runs, and says when it has to count again.
fn count(since: Option<Instant>, now: Instant, seconds: &State<u64>) -> Option<Duration> {
    // Nothing runs, so nothing is to be counted.
    let gone = now.duration_since(since?);
    seconds.set(gone.as_secs());
    // The rest of this second.
    Some(Duration::from_secs(1) - Duration::from_nanos(gone.subsec_nanos().into()))
}

/// `since` is set when the job begins, and `None` again when it is done.
fn app(since: State<Option<Instant>>) -> App {
    let seconds = State::new(0);
    let (began, counted) = (since.clone(), seconds.clone());
    App::new("Manual")
        .on_tick(move || count(began.get(), Instant::now(), &counted))
        .window("Manual", move |_| {
            Text::new(match since.get() {
                Some(_) => format!("Reading the manual: {} s", seconds.get()),
                None => String::new(),
            })
        })
}

#[test]
fn it_counts_only_while_the_job_runs() {
    let (began, seconds) = (Instant::now(), State::new(0));
    let after = |ms| began + Duration::from_millis(ms);
    assert_eq!(count(Some(began), after(2300), &seconds), Some(Duration::from_millis(700)));
    assert_eq!(seconds.get(), 2);
    assert_eq!(count(None, after(3000), &seconds), None);
    app(State::new(None));
}
```

- Kami calls it on the UI thread in each turn of its loop, just before the window is made: whenever
  something came in, and at the latest after the time that you returned. So it can come sooner than you
  asked. Look at the clock, and do not count the calls.
- **Return `None` when there is nothing to count.** Then the app sleeps until something comes in.
- The window waits for it, so it has to be quick.
- A time under 10 ms counts as 10 ms.
- It is not called while your app is ready to end. A later `on_tick` replaces the first.

## What you can rely on

- **One job at a time.** Kami asks for the next one only after the end of this one. In the example a
  second click during the work is not lost: the manual is read once more after it.
- **The window goes on.** After at most 8 pieces it is painted and gets its input, however quick the
  work is. A click counts also if a piece comes between the press and the release of the mouse button,
  as long as [the same button](clicks-and-keys.md) is still there.
- **Pieces do not pile up.** At most 32 wait. Then `send` waits until there is room.
- **If the thread cannot start,** `done` gets `false` and there are no pieces, and `complete` gets
  `None`. Tell the person.

## What you have to do yourself

- **Stop when `send` returns `false`.** The window is closed, and nobody listens any more. None of your
  closures on the UI thread is called after that.
- **Work that sends nothing does not hear of the close.** That goes for work that waits for something
  else, and for `Background::new`. Kami has no call to stop a job either. To let a person do that,
  share an `Arc<AtomicBool>` with the work and look at it there.
- **Give the work what it needs.** It cannot use a `State`, as that belongs to the UI thread. The
  compiler tells you. Copy the values out in `on_background`.
- **Look whether the result still fits.** The person can have opened another document in the
  meantime. Put a number of the document in the job, and compare it when a piece or the result comes.
- **Take the keys of selected rows in the handler of the click,** and not in the job. In `on_background`
  and when a piece or a result comes, `picked` [can still have rows that are
  gone](table.md#what-is-selected).
- **Do not start threads in the work.** The desktop gives an app two, and the UI thread and this one are
  both.

## Hear from a channel of the desktop

This is only for a program that is part of the desktop, such as Kokoro. `appd` gives a few of them a channel with a name at their start.
An ordinary app gets none. `App::line` takes it, and the loop of Kami waits for it, so you need no thread:

```rust
use kami::prelude::*;

fn app(heard: State<Vec<Vec<u8>>>, gone: State<bool>) -> App {
    let mut app = App::new("Apps");
    let line = app.line("programs");
    line.on_message(move |message| match message {
        Some(message) => heard.update(|all| all.push(message.to_vec())),
        None => gone.set(true),
    });
    app.window("Apps", move |_| {
        let line = line.clone();
        Button::new("Read again", move || {
            line.send(b"again");
        })
    })
}
```

- **Each message comes once, in order,** on the UI thread. So keep the handler short.
- **`None` is the end.** The other end is gone, somebody else spoke there, or your program never had the
  channel. It comes once, and nothing after it.
- **`send` says whether the message is on its way.** `false` is that there is no channel, or no room now. A
  message has at most 64 KiB.
- An app has one line. A later call of `line` takes the place of the first.
- Kami reads nothing in a message. Take it for what it is, bytes from another program.

## What has been tried


Host tests run the work in real threads, with a copy of the loop that has no window. They hold the
order, the end, the waiting and the close. Host tests of `App::line` hold its order and its end, with a
channel that they play themselves. For `on_tick` a host test holds how long the loop waits
(`the_loop_waits_as_long_as_the_app_says`). In a guest `kokoro-check` runs `on_tick`, and
`Background::pieces` with a single piece, the list of models for Kokoro. Work that hands over several
pieces has not been shown there yet. [Sumi Edit](../../../apps/Edit/README.md) uses `Background::new` to open and save.

## Related pages

- [Show a long text](long-windows.md#show-a-long-text)
- [Show rows in a table](table.md)
- [What a click or a key is for](clicks-and-keys.md), for what comes while the work goes on
