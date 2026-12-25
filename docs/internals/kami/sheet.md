---
title: "The sheet: a program at the top of the desktop"
description: How Kami asks windowd for a place at the top, when the edge stands still, what an app gets of it, and how Kokoro makes a panel of that.
audience: internals
subsystem: kami
topic: sheet
status: current
verified_at: "80af26b8fc25e0d0ad1793c860982285e0e414fc"
order: 40
sources:
  - user-std/kami/src/runtime/sheet.rs
  - user-std/kami/src/runtime.rs
  - user-std/kami/src/runtime/draw.rs
  - user-std/kami/src/view.rs
  - user-std/kami/tests/looks.rs
  - user-std/sumi-ui/src/paint.rs
  - user-std/sumi-ui/src/layout.rs
  - user-std/kokoro/src/panel.rs
  - user-std/kokoro/src/window.rs
  - user-std/kokoro/src/tests/panel.rs
  - user-std/windowd/src/spaces/sheet.rs
  - user-std/appd/src/driver/desktop/sheet.rs
---

# The sheet: a program at the top of the desktop

One program can come down from the top of the screen, and the windows of the others make room below it. That
place is the **sheet**. `windowd` has it, `appd` gives it to one program, and today that is Kokoro, the
assistant. This page follows that program's side through Kami: who asks for what, and when. The side of
`windowd` is in [the desktop page](../../desktop.md#the-sheet) and in [invariants](../../invariants.md) D7e, D7i
and D7t, and that of `appd` in D7j.

**In a guest Kami's side has opened the runner, moved it to a window, and closed that window. It has also gone from the
runner to the conversation at a question, was closed by its edge, and opened at the height for an unseen answer**
(`kokoro-check` on x86 and aarch64, 25 December 2026). Not run in a guest yet: a lock while an answer runs, and a
request while the person holds the edge. A test program that speaks to `windowd` itself has gone
through the places in a guest.

## The four places

| `At` | Where the window is |
| --- | --- |
| `Closed` | Out of sight. The program runs on. |
| `Runner(height)` | At the top, a line or two high. |
| `Conversation(height)` | At the top, with room to read. |
| `Window` | An ordinary window. So is every app without the place. |

An app takes a `Sheet` from `App::sheet`. `sheet.at()` says where it is, and a view that asks for it is made
anew when that changes. `sheet.go(at)` asks for another place. `sheet.runner(height)` says how high the runner
is to be. In an app without the place all this is there too: `at` is always `Window`, and `go` does nothing.

## From the start to the first opening

1. `appd` starts the program with `SUMI_SHEET=1`, on a connection that has the place. A Kokoro that somebody
   starts otherwise has neither, and is an ordinary window.
2. Kami asks for `CLOSED` before it draws anything. Else the first picture would show as a window.
3. It draws once, at the size that `windowd` gives a closed sheet.
4. When that picture was taken (`FrameDone`), Kami registers with `appd`. If that does not come within 8 seconds,
   `appd` takes the program for hung and ends it.
5. The app has said in the first picture how high its runner is. Kami tells `windowd` by asking for `CLOSED` once
   more, now with this height. So a person who pulls the edge down gets the right height too.

Then the program waits. If the launcher opens it, Kami asks for the runner.

An app that has something the person has not seen says so with `sheet.opens(Some(height))`. Kami then
asks for that height with room to read at once, so there is one slide. A person can also pull the edge down only as far as the
runner. Then Kami asks for the height when the edge stands still. If the person makes it lower after that, it stays so.

## Three things that are easy to get wrong

**Every `Configure` needs a new picture, also at the same size.** `windowd` opens the sheet and then waits for a
picture that was made after it, for 3 seconds. After that it closes the sheet. Kami draws at every one.

**A refused request is asked again, but not for long.** While the screen is locked, `windowd` refuses to open
the sheet. Kami tries again at each turn of its loop for 2 seconds, and then forgets it. It wakes for that, and it looks
at the time before it asks. Else a sheet could come down by itself after the unlock, and take the keys. If the sheet is
closed meanwhile, by the person or by a lock, Kami forgets the request at once.

**A request can be taken and do nothing.** While the person holds the edge, `windowd` says yes and moves nothing. Kami
asks again every quarter of a second until it hears where the sheet is, for the same 2 seconds. Known gap: `windowd` also
says where the sheet is when nothing has moved. Kami takes that for the answer, so the request can be lost. And if the app is
busy for longer than a quarter of a second right after an opening, and the person closes the sheet in that time, Kami can
ask once more and open it again.

**The height of the runner can change while a person moves the edge.** So Kami compares it with what `windowd` was
told last, and not with what the sheet has. `windowd` can give less than was asked, and asking again
would not change that.

## When the edge stands still

`windowd` says once where the edge goes, when the slide of 0.3 seconds begins. It does not say when it is over. While
a person drags the edge, it says each new height. So Kami counts: 0.4 seconds after the last word of `windowd`, the
edge stands still. Until then `sheet.moving()` is true.

`sheet.rests()` counts how often it came to stand still. An app gives this number to
`View::only_as_shown`, with the other things that a person has to read before a press. Then the time to read
begins when the edge rests, and [a press from before counts for
nothing](rows-and-clicks.md#a-press-only-for-what-was-seen).

## Closing

If the person closes the window of a program that has the place, it does not end. It goes back to the top,
closed. At a log-out the program is asked to end, as every app is, unless nobody has opened it yet. Then `appd`
ends it.

## Tests of an app

An app's tests have no desktop. With `kami = { …, features = ["testing"] }` in `[dev-dependencies]` a `Sheet` has the
calls that play its part: `without_desktop`, `is_chosen`, `moves_to`, `stands_still`, `asked_for` and `runner_height`. A
program is built without them, as one that calls them would not know any more where it is.

## How a panel looks

These are for every app, and Kokoro's panel is made of them:

| Call | What it does |
| --- | --- |
| `ground(Ground::Sheet)`, `ground(Ground::Well)` | What is behind a `Row` or `Column`: the paler ground of the sheet, or a sunken box. |
| `quiet()` | A button without its frame until it is pressed. A `FileTree` without its box, with its rows at the lower end and the chosen one in bold, and a click in it leaves the keys where they are. A `Scroll` whose short content is at the lower end. |
| `strong()`, `dim()` | Bold, and paler. |
| `hint(text)` | What a `TextEditor` shows as long as it is empty. |
| `least(width, height)` | The least size. With `grow(0)` in a `Row` this makes a column. |

A quiet list brings its chosen row into view when the app chooses another one. If the person has scrolled away
and nothing else is chosen, the list stays where it is.

## Kokoro's panel

`panel.rs` makes the view and `window.rs` has the rules. What goes to the model, and what has to be seen
before, is [invariant AI6](../../invariants.md), in the panel as in the window. The panel adds:

- **Nothing can be asked while the edge moves**, and in the half second after that.
- **Ask is off if something has no room.** That is so for more than three lines of labels, and for a panel that
  the person has made too low. The panel says why.
- **Stop has its own place**, which stays empty when no question runs. So Ask never comes to stand under a
  pointer that was on Stop.
- **Escape stops an answer first.** The next one closes the panel.
- **An answer that nobody has seen opens the panel to it.** That is one that ran while the panel was closed or as one
  line, also if it has ended or failed since. `panel` gives the height to `opens`, at least so high that the answer has
  room. If it failed, the notice says why until the person asks, stops, reads again or closes. A closing before the edge
  has come to rest does not count, as nobody could read it.
- **The height for reading is the last one at which the edge stood still.** Those on the way of a drag do not count.
- **A click on a question leaves the keys in the field**, so the next question can be typed at once.
- **At closing** the words in the field stay, for the next opening. They are nowhere but in the memory of the
  program, so they end with it, at a log-out too. A question that Kokoro was still comparing with the windows is
  called off. An answer that runs goes on. What the notice said is over, but for one thing: that the model may be
  another one stays until an Enter agrees to it, as with **New conversation**.

## Recap

The app says where it wants to be, and `windowd` says where it is. Kami closes before the first picture, asks
again for a short time, and counts until the edge stands still.

**Implementation.** `Sheet` in `user-std/kami/src/runtime/sheet.rs`: `turn` asks, `event` hears, `rest` counts.
`run` in `runtime.rs` calls them. `panel` in `user-std/kokoro/src/panel.rs` is the view.

**Evidence.** The host tests in `runtime/sheet.rs` have a desktop that takes or refuses what it is asked.
`user-std/kami/tests/looks.rs` has the looks. `user-std/kokoro/src/tests/panel.rs` plays the desktop with
`Sheet::without_desktop`. That the loop calls `turn` before it draws is only read from its text.
