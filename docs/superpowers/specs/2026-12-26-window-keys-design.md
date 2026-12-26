# Who gets a key in `windowd` (design)

Written 2026-12-26. Status: **built.** This describes the code as it is. The rules that a person notices are in
[invariant D7e](../../invariants.md). Where the two differ, the invariant counts.

## 1. Intent

One type decides for every key which window gets it, whether it waits, or whether it is for nobody. It is `Keys` in
[`keys.rs`](../../../user-std/windowd/src/keys.rs). It knows no scene and no client. The desk tells it what is on the
screen and what the person did, so it is tested alone.

**It has failed if** a key goes to a window that the person did not mean, if a line that has lost a part is run, or if the
keyboard stays silent without an end.

## 2. The state

`Keys` is in one of three states.

| State | A press | Fields |
|---|---|---|
| `Has` | goes to the owner, if it was made at `from` or later | `drawn`: frames up to this number are from before that, and may show another window in front |
| `Waits` | is kept, at most 64 | `goal`, `at` (no older press waits), `until`, the queue |
| `Nobody` | is dropped | `why`, `since` (no older press counts later) |

The owner is the window that has the keys on the desk. The front is the window in front in the last frame that was shown.
That one and the window behind it are noted when the frame is painted, as they can be gone since.

- **Goals:** the switcher's `Answer`, what the `Bar` does, a `Window`, the `Sheet`.
- **Reasons for nobody:** `NoWindow`. `Unseen`: no frame has shown the owner in front. `Started`: a program starts, and nobody
  knows its window. `Leaving`: the person closed the owner, a launcher or a menu of the bar. `Spent`: the sheet is open
  without a picture, and what waited for it is lost.

Beside the state there are:

- **`Line`**, whether the line that the person types may go on. `Whole`. `Moved`: it would go on in another window; a choice
  or a pause ends that. `Hole`: a part of it is lost; only a pause ends that.
- **`Typing`**, which keys are down, and when the last one was typed or lost.
- **`due`**, the answers that the switcher owes, oldest first.
- **`closed`**, the menu or launcher that the person closed last, when, and which window was behind it.
- **`given`**, when the last press was made that a window got.
- **`raises`**, how often a window had come forward when the person last brought one forward.

## 3. What it sees

`Desk::sight` makes a `Sight`: the time of the turn; the owner, whether it is on the screen, whether it stays there in all
frames that are on their way, and whether it is a sheet without a new picture or a menu of the bar; the window that is next
if the owner goes; the front, the window behind that in the same frame, and the display's time of the first frame that had
the front there; the numbers of the last frame shown and painted; when the owner last came forward, how often a window did
that, and how often until the shown frame was painted; and the open launcher.

A time of an event is compared with the display's time of a frame, and not with the moment when `windowd` heard of it. So it
does not matter how late `windowd` reads.

## 4. What it is told

| Call | When |
|---|---|
| `hear`, then `route` | For each key. `route` takes the `Heard` that only `hear` makes, so no key is routed unheard or twice |
| `choose` | The person chose a window, the switcher, the bar, the launcher or the sheet |
| `start` | A key or a click starts a program. For a click, at the time when the button came up |
| `send_away` | The person closed a window, a menu or the launcher |
| `asked` | A client asked the desk for something and was answered: the switcher's answer, what the bar does, or neither |
| `look` | A program or a frame changed something. Twice is as good as once |
| `take` | At the end of a turn: the keys that waited, if their window is there |
| `lose` | A client did not read its keys |
| `epoch` | The lock, a prompt or a console took the seat |

What the person did in an event is noted as `Did`, and `Desk::person_did` hands it on when the desk has done it. The
compiler does not see a `Did` that was forgotten.

## 5. What happens

**Lose** means: the line has a `Hole`, and the pause counts from now, if a press or repeat was dropped that is no modifier.

**Settle(t)** is the way out of most waits. No owner: `NoWindow`. A sheet without a picture: `Spent`. The front is not the
owner: `Unseen`. The person closed the owner less than 2 s ago: `Leaving`. Else the owner `Has` the keys, from the later of
`t` and the time when it came to the front. For a menu that was closed and stayed, not from before the end of its 2 s.

### Keys

| # | State | Input | What becomes of it |
|---|---|---|---|
| 1 | any | release | To the owner if it got the press, or into the queue if that has it. Else dropped |
| 2 | `Has` | press or repeat; line not `Whole`, or older than `from` | Dropped; lose |
| 3 | `Has`, `Started` | any other repeat of a key that is not down in the owner | Dropped, and no loss by itself |
| 3a | `Waits` | repeat of a key that is not down in the queue. The window before can have its press | The same |
| 4 | `Has` | any other press or repeat | Given. Return in a menu of the bar is also a start (row 21). If the owner is not on the screen: dropped; lose |
| 5 | `Waits` | press; older than `at`, the line has a `Hole`, or it has `Moved` and no answer is awaited | Dropped with the queue; lose |
| 6 | `Waits` | any other press, or a repeat of a key that is down in the queue | Kept. With the 65th all are lost, and a sheet is `Spent` |
| 7 | `Started` in a menu | press, or repeat of a key that is down in the menu, from after the start, no `Hole`, the menu is in front on the screen | Given to the menu. The line has `Moved` |
| 8 | `Nobody` | any other press or repeat | Dropped; lose |
| 9 | any | press after 500 ms without a key or a loss, no other key down | The line is `Whole`. If that long after a start: settle. Then as above |

A key that is down for 10 s counts as one that hangs, and not as down, unless it is a modifier.

### Frames and programs

| # | State | What happened | Then |
|---|---|---|---|
| 10 | `Has` | A frame that was painted after `drawn` shows another program's window in front | `Unseen` |
| 11 | `Has` | The owner is now another window of the same program | It has the keys if it is in view; else settle |
| 12 | `Has` | The owner is now another one, and nobody chose that | The line has `Moved`; settle |
| 13 | `Waits` for a window or the sheet | It is the owner and in view | It `Has` the queue, and all from `at` on |
| 14 | `Waits` for an answer | The owner changes | The line has `Moved`. The wait goes on |
| 15 | `Waits` for a window or the bar | The owner is another one that nobody chose | The queue is lost; settle |
| 16 | `Unseen`, `NoWindow`, `Spent` | anything | Settle |
| 17 | `Started` | A window is in front on the screen that came forward after what the person knew at the start | Settle |
| 18 | `Leaving` | The owner went, and the next one is the window behind it (section 6) | It has the keys at once if it is in view; else `Unseen` |
| 19 | `Leaving` | Another window is the owner, or 2 s are over | Settle. In another window the line has `Moved` |

### The person

| # | What they did | Then |
|---|---|---|
| 20 | Chose a window | In view: it `Has` the keys from then on. Else they wait for it. The same window as before: nothing changes |
| 21 | Started something | `Started`. What waited is dropped |
| 22 | Closed the menu or launcher that has the keys | Settle, which makes it `Leaving` |
| 23 | Chose in the switcher, or clicked on the bar | The keys wait for the answer or the bar |
| 24 | Opened the sheet | The keys wait for its picture |
| 24a | Called the launcher | It can come late or never. A window that `Has` the keys keeps them for what is pressed from then on. Else settle |
| 25 | Did one of these before a press that was given already, or that waited and is dropped by it | The same, and the line has a `Hole`. In row 22 the press was given to the menu or launcher |
| 26 | Clicked on a window | The same as a choice, but a line that has `Moved` stays so |

All but row 26 make a `Moved` line `Whole`. What was typed before the choice and waited for an older one is dropped, and that is
no loss. The answers that are due do not count any more, but stay counted. They still count after a choice in the switcher,
after a menu or launcher is closed, and after a sheet that comes for an owed press (section 7).

### Requests of clients

| # | Request | Then |
|---|---|---|
| 27 | The last answer of the switcher in its time, or what the bar does after a click | The keys wait for that window |
| 28 | The switcher answers after its 2 s | The keys from now on wait for that window. If it did not have them already, the line has a `Hole` |
| 29 | After a row of its menu the bar brings a window or moves the keys | The keys from now on wait for the window that has them then |
| 30 | After a row of its menu the bar does something else | The row started nothing. The menu counts as closed by the person, with the window behind it that is next now |
| 30a | The program of the sheet closes it without a picture. The keys wait for the sheet, or it is the owner | The queue is lost. The line has `Moved` if nothing was, and the pause counts from now. `NoWindow`, and row 16 settles |
| 30b | The same, and the keys wait for something else or another window has them | Nothing. That the window behind is the owner now does not end a wait for the bar (row 15) |
| 31 | The last answer of the switcher is refused in its time | The queue is lost; settle |
| 31a | Another request is refused, also one of the bar after a click | Nothing. The time of a wait runs on |

## 6. A closed menu

The person closes a menu and types on without a pause. They mean the window that they saw behind it. So `send_away` notes
that one from the last frame, and row 18 holds only if

- this window is the next owner, or another one of its program. A dialog can go before the menu does, and its window reads the
  same line. If a window of another program is next, that was not what the person saw, and
- it has not come forward since that frame. If a program brought it, that is as with any window that comes by itself.

In all other cases a frame has to show the new owner in front first, and the rest of the line is for nobody. If no frame has
shown the menu yet, the window behind it is the front.

After row 30 the bar itself has changed what lies behind, so the desk's next window counts there and not the frame's. If
the row closes the window behind the menu, that window is still the next one at that moment. When it has gone, row 12 or 19
holds, and the line ends.

## 7. Time

| Limit | Runs from | Length | Then |
|---|---|---|---|
| The switcher's answer | the choice | 2 s | The queue is lost; settle |
| What the bar does | the click | 2 s | The window from the click still has the keys: they wait for its picture. Else lost |
| A window's picture | the choice. In rows 28 and 29, the request | 10 s | The queue is lost; settle |
| The sheet's picture | the turn in which `windowd` opened it | 10 s | The queue is lost, `Spent` |
| The pause | the last key, or the loss if that was later | 500 ms | Row 9 |
| After a start | the start, or the last key | 500 ms | Row 9 |
| A closed menu or launcher | the close | 2 s | It is a window like any other |

`Waits` cannot be made without `until`, and `wake_at` answers with it. `Nobody` keeps nothing.

**The owed press** is not in `Keys`. If nobody serves Super+Space, `Hold` in `start.rs` takes the keys from every window on the
desk, so `Keys` has no owner. After 10 s `Desk::end_hold` gives the desk its owner back, and `Keys` settles in the next `look`
(row 16). Who typed meanwhile has a `Hole` in the line and needs a pause. Who did not can type at once. If the person has
chosen in the switcher meanwhile, that wait goes on.

## 8. Tests

- `keys/walk.rs` tries every row of up to five things, on the desktop and in a menu of the bar, and longer rows at random, with
  frames up to three late. It judges by what was on the screen and what the person did. It asks `Keys` only how many keys
  wait and what it expects from the bar and the switcher.
- `tests/kept/late/walk.rs` and `tests/room/start/walk.rs` do the same at random with a whole `Desk`.
- `tests/kept/late/claims.rs` has one test for each case that was once wrong.
- `keys/line.rs` tests the pause alone.

## 9. Limits

- An older click that is read after a key cannot take that key back. The rest of the line is dropped.
- The switcher's answers carry no number and are counted (D7e).
- `windowd` cannot see what a row of the menu does. It learns that from what the bar asks for, or from the window that comes.
