---
title: Do slow work without stopping your window
description: Hand a slow job to a second thread, take its result or its pieces back into the window, and know when it ends and when it does not.
audience: developers
subsystem: kami
topic: background-work
status: current
verified_at: "0000000000000000000000000000000000000000"
order: 35
sources:
  - user-std/kami/src/runtime/background.rs
  - user-std/kami/src/runtime.rs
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

## What you can rely on

- **One job at a time.** Kami asks for the next one only after the end of this one. In the example,
  pressing the button with **Space** during the work reads the manual once more after it.
- **The window goes on.** After at most 8 pieces it is painted and gets its input, however quick the
  work is. But [a click can be lost](#a-click-while-pieces-come).
- **Pieces do not pile up.** At most 32 wait. Then `send` waits until there is room.
- **If the thread cannot start,** `done` gets `false` and there are no pieces, and `complete` gets
  `None`. Tell the person.

### A click while pieces come

This is a fault of Kami, and it is being fixed. If the window changes between the press and the release
of the mouse button, a click on a button or a checkbox does nothing. A piece that changes a `State` is
such a change. So in the example a click during the work is often lost. A row of a list can be chosen,
and keys work: **Tab** to the button, then **Space**.

## What you have to do yourself

- **Stop when `send` returns `false`.** The window is closed, and nobody listens any more. None of your
  closures on the UI thread is called after that.
- **Work that sends nothing does not hear of the close.** That goes for work that waits for something
  else, and for `Background::new`. Kami has no call to stop a job either. To let a person do that,
  share an `Arc<AtomicBool>` with the work and look at it there. A button that sets it is subject to
  [the same fault](#a-click-while-pieces-come), so give the command a key as well.
- **Give the work what it needs.** It cannot use a `State`, as that belongs to the UI thread. The
  compiler tells you. Copy the values out in `on_background`.
- **Look whether the result still fits.** The person can have opened another document in the
  meantime. Put a number of the document in the job, and compare it when a piece or the result comes.
- **Take the keys of selected rows in the handler of the click,** and not in the job. In `on_background`
  and when a piece or a result comes, `picked` [can still have rows that are
  gone](table.md#what-is-selected).
- **Do not start threads in the work.** The desktop gives an app two, and the UI thread and this one are
  both.

## What has been tried

Host tests run the work in real threads, with a copy of the loop that has no window. They hold the
order, the end, the waiting and the close. `Background::pieces` has not run in a guest yet. [Sumi
Edit](../../../apps/Edit/README.md) uses `Background::new` to open and save.

## Related pages

- [Show a long text](long-windows.md#show-a-long-text)
- [Show rows in a table](table.md)
- [What a click or a key is for](clicks-and-keys.md), for what comes while the work goes on
