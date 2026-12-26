---
title: "The sheet: a program at the top of the desktop"
description: How Kami asks windowd for a place at the top, when the edge stands still, what an app gets of it, and how Kokoro makes a panel of that.
audience: internals
subsystem: kami
topic: sheet
status: current
verified_at: "531017063cd468ed471591e28d43b2c7c45ee731"
order: 40
sources:
  - user-std/kami/src/runtime/sheet.rs
  - user-std/kami/src/runtime.rs
  - user-std/kami/src/runtime/line.rs
  - user-std/kami/src/runtime/draw.rs
  - user-std/kami/src/view.rs
  - user-std/kami/tests/looks.rs
  - user-std/sumi-window/src/transport.rs
  - user-std/sumi-ui/src/paint.rs
  - user-std/sumi-ui/src/layout.rs
  - user-std/kokoro/src/panel.rs
  - user-std/kokoro/src/apps.rs
  - user-std/kokoro/src/view.rs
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
(`kokoro-check` on x86 and aarch64, 25 December 2026). It has opened apps, there and in the checks of the login, of
Edit and of opening files (26 December 2026). Not run in a guest yet: a lock while an answer runs, and a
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
6. Kami gives the memory of the picture back (`Sheet::gives_back`). At 1280 dots wide and 65 lines high that is 82
   pages, or 328 KiB, and a closed sheet can wait all day.

Then the program waits. If somebody opens the app, Kami asks for the runner.

## The key and the programs

`sheet.takes_key(terminal)` binds Super+Space for the program. From then on `windowd` opens and closes the sheet by that key
itself, and calls `terminal` at Super+Enter. Kami asks for the key again at each turn until it has it, as the launcher can still
have it. Kokoro calls this at the first word on its channel to `appd` for programs (`App::line`), so the key is
the launcher's, if that runs, until Kokoro can open apps.

When the person has opened another app in the sheet, the program calls `sheet.started()`. The sheet closes, and what the
person types next is for the window that comes ([D7e](../../invariants.md)). An ordinary window stays open. `windowd`
believes this only for a Return or a click that it gave to the sheet.

**While the sheet is closed, it has no memory for a picture.** `windowd` keeps a copy of its own, and shows that
one when the sheet opens. The first new picture after an opening takes new memory. Kami keeps the memory as long as:

- a picture is still to be drawn, or `windowd` has not answered the last one
- a request for a place is still to be made, or was taken and its word has not come
- a word about the sheet waits to be read, as that can be an opening.

A closed app can still draw, such as when an answer comes in pieces. New memory for each piece would cost two more
requests every time. So if a picture follows less than 1.5 seconds (`QUIET`) after memory was given back, Kami keeps the
memory until nothing was drawn for 1.5 seconds. That is more than a second, because an app that counts seconds draws
once in each. A picture that comes alone gives its memory back at once. If `windowd` is too busy to take
it, Kami tries again when its loop next comes round. An error there never ends the app by itself.

An app that has something the person has not seen says so with `sheet.opens(Some(height))`. Kami then
asks for that height with room to read at once, so there is one slide. A person can also pull the edge down only as far as the
runner. Then Kami asks for the height when the edge stands still. If the person makes it lower after that, it stays so.

## Five things that are easy to get wrong

**Every `Configure` needs a new picture, also at the same size.** `windowd` opens the sheet and then waits for a
picture that was made after it, for 3 seconds, if the person opened it by the edge or with Super+Space. After that
it takes the place away, and `appd` ends the program. Kami draws at every one.

**An opening without memory closes again.** `windowd` cannot see that a program has no memory, so Kami says it. If the
memory for the first picture after an opening is refused for 2 seconds (`SHORT`), Kami asks for `CLOSED`
(`Sheet::closes_again`). The program lives on, with the words in its field and its conversation. The sheet does not open
again by itself, and the next opening tries anew.

- `windowd` ignores such a request in the first second after the opening. It can have been on its way before the person
  pressed. Kami asks again after 0.25 seconds.
- A program that hangs asks for nothing, so it is still found after 3 seconds, if the person opened the sheet by the edge or
  with Super+Space. If the program opened it by itself, as Kami does for the launcher, `windowd` sets no limit. Only Kami
  closes it then.
- Each opening has all its time. If the person closes the sheet while there is no memory, Kami asks for `CLOSED` once more.
  From that `windowd` hears that the program lives, and starts to count anew at the next opening. If the person is
  faster than this request, both go on counting where they were.
- Before the very first picture it is not so. `windowd` tells the place of the sheet only once it has drawn, so Kami does
  not hear of such an opening. A program that gets no memory for that picture is still taken for hung after 3 seconds.
- What waited for the sheet is lost. The window from before has the keys again after a pause of half a second. If the
  launcher opened the sheet, nothing waits: what is typed reaches the program at once, and only what comes after the close
  needs the pause.
- It is the same at every height, and if the launcher opened the sheet. An open sheet that has shown a new picture stays,
  also if there is no memory for a new size.
- `windowd` logs `sheet closed without a picture`.

**A refused request is asked again, but not for long.** While the screen is locked, `windowd` refuses to open
the sheet. Kami tries again at each turn of its loop for 2 seconds, and then forgets it. It wakes for that, and it looks
at the time before it asks. Else a sheet could come down by itself after the unlock, and take the keys. If the sheet is
closed meanwhile, by the person or by a lock, Kami forgets the request at once.

**A request can be taken and do nothing.** While the person holds the edge, `windowd` says yes and moves nothing. After
each yes it says where the sheet is, also if that is the old place. Kami waits for that word and does not ask again before
it: the app can have been busy, and the person can have closed the sheet since. If the word is the old place, the request
is over, and nothing has moved for the app. Asked again at once, this would go on for as long as the person holds the edge.
So a request made then is lost. Only the one for `sheet.opens` is made again: once each time that the edge has moved and
stands still, until the sheet is as high.

**A choice of the app is not lost, and not older than a close.** Somebody can open the app again just after they
closed the sheet, before Kami has read `CLOSED`. So a choice (`is_chosen` in the tests) only sets a flag. The next turn
that has read all words of `windowd` makes a request of it, if the sheet is closed then. An answer that is still due
delays it, and does not end it. After 2 seconds the flag is forgotten.

**What `windowd` has said is read before anything is asked.** An app can be busy for a moment, and the person can close
the sheet in that time. Asked from the old place, the sheet would open again and take the keys. So just before each
request, and before the edge counts as standing still, Kami looks whether a word about the sheet is waiting
(`Window::sheet_waits`). If so, it asks nothing in this turn of the loop. It draws, and handles the waiting events one by
one, in their order. A wish waits meanwhile, for its 2 seconds at most, and a close among those events ends it. If
32 events or more wait, Kami cannot know, and does not ask either.

**The height of the runner can change while a person moves the edge.** So Kami compares it with what `windowd` was
told last, and not with what the sheet has. `windowd` can give less than was asked, and asking again
would not change that.

### What is still open

- **No memory at an opening, and nothing on the screen says so.** The sheet closes again after about 2 seconds, and only
  the log says why. A notice would need memory for a picture too. The bar could show one in the picture that it has
  already. That is not built.
- **A close just after a choice.** If the person closes the sheet after they chose the app and before the next turn, Kami
  takes the close for the older of the two, and the sheet opens. Super+Space does not have this, as `windowd` handles it alone.
- **A close at the very moment of a request.** The person can close the sheet after Kami has looked, and before `windowd`
  reads the request. Then the sheet opens again. Kami cannot prevent this, and `windowd` cannot see it: a request
  (`Role`) has the place and the height that are wanted, and nothing of what the program knew. A change of the protocol
  would end it. `windowd` would count each move that the program did not ask for, `SheetAt` would carry that number, and
  a request for the sheet would carry the last number that was read. `windowd` would refuse one with an older number. That
  is not built.
- **An edge that is held as high as the runner.** If the person holds it there for 0.4 seconds and then lets go at exactly
  that height, nothing moves, so Kami hears nothing new. The runner stays, also if there is an answer that nobody has
  seen. They can pull the edge down further.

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

`windowd` opens the sheet by itself, so `appd` hears of that from the program. Kokoro says it at its first opening, once,
on its channel for programs (`Menu::Shown`), and says it again until the message is sent. `appd` reads nothing from
that channel while an app starts, so at a log-out just then Kokoro is asked too.

## Tests of an app

An app's tests have no desktop. With `kami = { …, features = ["testing"] }` in `[dev-dependencies]` a `Sheet` has the
calls that play its part: `without_desktop`, `is_chosen`, `moves_to`, `stands_still`, `asked_for`, `runner_height`, `says_started`, `has_key` and `terminal_key`. A
program is built without them, as one that calls them would not know any more where it is.

## How a panel looks

These are for every app, and Kokoro's panel is made of them:

| Call | What it does |
| --- | --- |
| `ground(Ground::Sheet)`, `ground(Ground::Well)` | What is behind a `Row` or `Column`: the paler ground of the sheet, or a sunken box. |
| `quiet()` | A button without its frame until it is pressed. A `FileTree` without its box, with its rows at the lower end and the chosen one in bold, and a click in it leaves the keys where they are. A `Scroll` whose short content is at the lower end. |
| `strong()`, `dim()` | Bold, and paler. |
| `hint(text)` | What a `TextEditor` shows as long as it is empty. |
| `Match::new(name, beside, marked, press)` | A row of something that a search found: the name, what it is at the right, and the marked one in the colours of a selection. A click leaves the keys in the field. A long name is cut before what is beside it, and that is never cut away. |
| `selected_anew(number)` | A field selects all its words when the number is another one than before. |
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
- **The rows of what the words find** are above the field (`matches` in `view.rs`), as in mockup 23: the question at the
  top, and the best app next to the field. While an app is marked the labels are not there, and Enter needs no picture first.
- **The field moves once while the person types.** The panel hangs from the top of the screen, so its field moves when the
  panel gets another height. The runner gets higher for more rows, at most six, and as a runner it gets lower only when
  it closes (`Window::found`). So for a question that found an app at its first letter there is empty ground above the
  field. Mockup 23 differs: its panel gets lower as soon as the words find nothing. Enter on a question gives the panel
  the height for reading, which can be lower too: from a runner with six rows, 267 dots, it goes to 222, and the
  field moves up by 45. Until the panel has the height, the picture has the field and no rows, as these would push it out. In a
  conversation the height is the person's. The rows take their room from the answer, as many as fit, and give
  it back when the words find nothing.
- **At closing** words that found an app are over. A question in the field stays, for the next opening, and is
  selected, so that new letters take its place. It is nowhere but in the memory of the
  program, so it ends with it, at a log-out too. A question that Kokoro was still comparing with the windows is
  called off. An answer that runs goes on. What the notice said is over, but for one thing: that the model may be
  another one stays until an Enter agrees to it, as with **New conversation**.

## Recap

The app says where it wants to be, and `windowd` says where it is. Kami closes before the first picture, asks
again for a short time, and counts until the edge stands still.

**Implementation.** `Sheet` in `user-std/kami/src/runtime/sheet.rs`: `turn` asks, `event` hears, `rest` counts,
`gives_back` returns the memory, and `closes_again` ends an opening without memory. In `windowd` that is `Desk::gives_up`
in `spaces/sheet.rs` and `sheet_gave_up` in `start.rs`.
`run` in `runtime.rs` calls them. `panel` in `user-std/kokoro/src/panel.rs` is the view.

**Evidence.** The host tests in `runtime/sheet.rs` have a desktop that takes or refuses what it is asked.
`user-std/kami/tests/looks.rs` has the looks. `user-std/kokoro/src/tests/panel.rs` plays the desktop with
`Sheet::without_desktop`. That the loop calls `rest` and `turn` in this order, before it draws and before it reads the next
event, is only read from its text. `Window::sheet_waits` is built only for Sumi, and no test has run it: the
host tests have their own list of waiting words. The same is so for `Window::is_pending`, `Window::has_idle` and
`Window::is_refused`, which say whether there is memory to give back, and whether it was refused.
How long the first picture takes
with new memory is the number in `sheet shown after` ([the lines of `windowd`](../../desktop.md)). `kokoro-check` holds it
under 3 seconds. No run has told it yet.
