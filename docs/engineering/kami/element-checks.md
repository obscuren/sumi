---
title: Use each element of Kami in a guest
description: Install the test app Print Shop in Sumi, use each page by keys alone and by mouse alone on two screens, and read the pictures.
audience: engineering
subsystem: kami
topic: element-checks
status: current
verified_at: "5a7657e0f4e1a32d9fdd168bb08aa2df9d3d8fb8"
order: 10
sources:
  - xtask/src/sdk/shop.rs
  - xtask/src/sdk/fixtures/signal.rs
  - xtask/src/sdk/acceptance.rs
  - xtask/src/sdk/acceptance/look.rs
  - xtask/src/sdk.rs
  - apps/Shop/
---

# Use each element of Kami in a guest

`cargo xtask elements-check` installs [Print Shop](../../../apps/Shop/README.md), a test app with
a table, a splitter, fields, a checkbox, radio buttons, a drawing, long texts and a field with labels.
It uses each page once by keys alone and once by mouse alone, at 1280x800 and at 1920x1200.

| Level | Shows | Needs |
| --- | --- | --- |
| [Host tests](#host-tests) | That the steps name real lines and real places, and that no image for users has the app | A Mac, a minute |
| [Guest boots](#guest-boots) | The whole way of a key and a click: QEMU, the driver, `windowd`, Kami, the app, and the picture | 8 GiB of memory for the guest, about five minutes |
| [The pictures](#read-the-pictures) | What looks wrong to a person | Somebody who looks |

## What counts as proof

An app has no log. There are two kinds of proof:

- **Pixels.** Each step, but for the keys [right after **Tab**](#letters-right-after-tab), waits
  until chosen points of the screen have a certain colour: a selected
  row, the thumb of a scroll bar, the arrow in a header, the line around the element with the
  focus. The walk with the mouse goes further. Its pictures must be the same, pixel for pixel, as
  those of the walk with keys, in the whole window or in the parts where the focus makes no
  difference. For each page the points include a letter or a shape that an empty page and the
  other pages do not have.
- **Lines of `windowd`.** They say that a window of a certain size was shown or closed. The
  small program [`signal W H`](../../../xtask/src/sdk/fixtures/signal.rs) shows a window of W by H
  and ends, so a shell can tell the check a result: `[ 'Ink Works' = 'Ink Works' ] && signal 310
  210`. That is how the check knows which text was copied from a field. With a title after the two
  numbers, `signal` stays open. While a sheet is open, the line has a smaller height and `serial=2`.

**A press is for the picture on the screen** ([D7l](../../invariants.md)). A click right after a drag of a
scroll bar is for the row that was at that point before, if Sumi has not shown the end of the drag yet. So
the walk waits for a picture after the window has opened, after each drag and after the wheel, before the
next press. It does not wait between clicks that move nothing, such as the two on the name "Total".
`no_press_is_for_a_picture_that_nobody_waited_for` holds it to that.

**A picture that a later step compares with has to be the last one.** Sumi can show a picture after each
key. If two keys come before a picture is taken, it has to wait for something that only the second one
changes. Else the walk by mouse is compared with a window that was only there for a moment. No test finds
that, so look for it when you change a step.

| Page | By keys | By mouse |
| --- | --- | --- |
| Orders | **End** to the last of 5,000 orders, **Home**, two rows with **Shift**, the splitter with the arrows, sort by total and back | Scroll bar to the last order, wheel away and back, two rows with **Ctrl**, drag the splitter, sort by total and back |
| Customer | Fill in three fields, checkbox, radio button, copy the name into a terminal. **F1** in the password opens a dialog: a **Return** right after it does nothing, and one after a pause presses "OK" | Click each element. The letters come from the keyboard. |
| Drawing | Open it | Open it, same picture |
| Conversation | Go through the three questions with the arrows, select two lines of an answer, copy them and paste them without going to the field first, mark the last label with **Backspace** and remove it with the next one, **Return** sends | Click each question, select the same lines by dragging, "Copy" and "Paste" from the menus, the `×` of the last label, "Send" |
| Description | **End** to the last line on the small screen | Wheel and scroll bar on the small screen |

Each walk ends with **Close** from the window's menu.

## Host tests

```sh
git rev-parse HEAD
git status --short
cargo test --locked --offline -p xtask shop
```

**Failure:** any test that fails, or fewer than twelve tests run. Four of them are of
[`kokoro-check`](../assistant/model-checks.md#kokoro-check), which uses this desktop too.

`the_steps_of_elements_check_name_real_lines` holds the lines that the steps wait for against
lines from a boot that passed. `the_mouse_goes_where_the_walk_says` follows the pointer.
`the_keys_do_not_wait_for_the_focus` holds the walk to typing [right after
**Tab**](#letters-right-after-tab). `the_shop_is_in_no_shipped_image` looks at the images and at the
sources of xtask.

## Guest boots

**Initial state.** The pinned toolchain and QEMU are there, and [`cargo xtask
doctor`](../../../README.md) finds nothing missing. The check makes its own disk with the account
`shelltest`. It never opens your run disk or `conf/accounts.local`.

**Before the first step,** write down the revision, the architecture, the version of QEMU, whether
it emulates the processor, and the load of the Mac (`uptime`). The more other work there is, the
slower the guest: in the [observations](#observations) the large screen needed 142 s at a load of 10
to 14, and 158 s at 15 to 27, still without the page "Conversation". A step can run out of its time
for that reason alone.

```sh
cargo xtask --arch x86_64 elements-check
```

The guest gets 8 GiB (`SUMI_DESKTOP_MEMORY_MIB=1024` gives it 1 GiB). The command prints the
directory of the pictures, and `xtask: elements-check: the small screen passed`, then
the same for the large one.

**Limits.** 480 s for each boot, which only stop a whole run that hangs on a busy Mac, 30 s for each
point or part that a picture is checked for, and 60 s for each line of the log that a step waits
for. The launcher has 20 s to show, and before the first terminal 20 s more for its list. After it
shows its field the walk waits 1.2 s more before it types, as letters that come before the launcher
asks for them are lost. The picture is taken again until it is right. Most of the time of a boot is
pauses and the gaps between keys and moves of the mouse, about 130 s on the large screen before
there was the page "Conversation". A slow guest does not make those longer.

**Failure criteria.** A picture that does not come in its time, a line that does not come, a `FAIL`
or a crash in the log, or files in `/sys` that changed. If a step fails, look at the last picture
before you repeat the run: it shows what the window had instead. It is the only `.ppm` file left in
`elements-shots-PID/`. The picture of the launcher before the first terminal is `launcher.ppm` in
`elements-PID/`, and stays there after every run. If QEMU still runs when a step fails, the check
also takes a picture of the whole screen at that moment. The error names that file, `failed.png` in
`elements-PID/`, and the load of the computer with its number of processors. If the load is higher
than that number, repeat the run when the computer is quiet. The log is what the command printed, so
save that too.

If a line did not come, the error also names `failed-cores.txt` in `elements-PID/`. It holds what QEMU
said about each processor core of the guest, twice, one second apart: whether the core ran or waited
(`HLT=1` on x86), and where. **The registers in it can hold text that somebody typed, a password
too.** So the file stays in `target/`: do not send it to anybody, and do not keep it with the record of
the run.

**The guest's clock.** The error says at what rate the guest measured its clock, and how many seconds
passed in the guest for each second on this computer, between the first line of the log and the last.
The second number is about 1. A guest whose clock runs too slow seems to stand still, because every
pause in it takes longer: at 0.12 a pause of 3 s takes 26 s. If the number is more than a tenth away
from 1, the command prints a warning that begins with `xtask: warning: the guest's clock`, also when
the check passes. In a boot of less than 5 s only the rate is given. How the kernel finds the rate is
[rule X12](../../invariants.md#9-hardware).

**Clean up.** The PNG pictures are in `target/sumi/boots/elements-shots-PID/` (on ARM in
`target/arm-boots/`), 123 for a whole run. Keep them with the record of the run. The disk of the
last boot stays beside them, in `elements-PID/`, also after a run that failed. Remove both. Check
with `ls target/sumi/boots` (on ARM `ls target/arm-boots`) that no `elements-` is left. `git status`
does not show them, because Git ignores `target/`.

### Letters right after Tab

A fast typist does not wait for the line around a field, and neither does the walk with keys. The
**Tab** and the first letter go to QEMU in one write, 2 ms apart, and the next letters follow 50 ms
apart. The same goes for **Tab** and **Space** on the checkbox, on a radio button and on a tab. A
large window under emulation needs up to a second for a picture, so most of these keys come before
the picture that shows the focus.

The walk with the mouse waits for the line, and its picture of the page must be the same. So a letter
that is lost or goes to another element fails the check: in `keys-filled`, in `keys-selected`, in
`mouse-filled`, or in the terminal, where a shell compares the name.

It would fail with a `windowd` that gives a key its text only if the element with the focus in the
last picture takes text. Then a letter right after a **Tab** into a field is lost, and a **Space**
right after a **Tab** out of one does nothing. Kami
[asks for the text once, before its first picture](../../internals/kami/rows-and-clicks.md#the-text-of-a-key).

## Read the pictures

The check knows only the points and parts that it compares. Look at each picture as a person would:
is a text cut off, is it clear what has the focus, does something stand at the wrong side? Write
down what you see for each picture, also when nothing is wrong.

## What it does not show

- Letters typed right after a click into a field, or right after the launcher or a new terminal
  opens. The check waits there.
- The commands "Mark as paid" and "Rename", which do nothing in this app, and a menu on a row or a
  tab.
- A wider column, the dark colours, and a screen with two pixels for each point.
- How long an element takes. The program `keypress` in `user-std/kami` measures that on the host.
- What a screen has outside the points and parts that are compared.

## Observations

All on 24 December 2026, on a Mac with an M5 Max (18 cores), macOS 27.0.1 and QEMU 9.1.0, which
emulates the processor for both architectures. Other work ran on the Mac at the same time.

| Revision | Run | Load of the Mac | Result |
| --- | --- | --- | --- |
| Working tree on `0b980f28`, first version of the walk | x86_64, small | 14 to 21 | Passed in 113 s |
| The same | x86_64, large | 21 | Failed: keys were lost [right after Tab](#letters-right-after-tab) |
| Working tree on `0b980f28` | x86_64, small and large | 14 to 19 | Passed in 119 s and 145 s |
| The same | x86_64, small and large | 15 to 27 | Passed in 130 s and 158 s |
| The same, with one more wait for the focus | x86_64, small and large | 10 to 14 | Passed in 120 s and 142 s |
| The same as the last one | x86_64, small and large | 14 to 19 | Passed in 122 s and 146 s |
| The same | aarch64, small and large | 10 to 20 | The small one passed in 125 s. The large one was stopped from outside in its last step, and nothing had failed before. |
| The same | aarch64, small and large | 14 to 15 | Passed in 127 s and 140 s |
| Working tree on tree `7f2c0197`, with more points for each page | x86_64, small and large | 15 to 21 | Passed in 146 s and 167 s |
| The same | aarch64, small and large | 16 to 18 | Passed in 141 s and 155 s |
| Tree `f8ba9f47`, typing right after **Tab** | x86_64, small and large | 21 at the start | Passed in 132 s and 148 s |
| The same | aarch64, small and large | 21 at the start | Passed in 132 s and 144 s |
| The same, but Kami and `windowd` as they were before the first letter after **Tab** was kept | x86_64, small | Not noted | Failed in `keys-filled`, as it should: the name was "nk Works" and the password had nine dots of ten |

Six more runs are not in the table, as they failed through faults of the check itself. Its test
program ended before `windowd` had written its line, pauses were too short for the large window, a
picture was taken before the last letters were in it, the table no longer had the focus when the
page opened, and the pointer was beside the table when the wheel turned. The sixth was stopped by
hand, because it had the last fault too.

The two runs of tree `7f2c0197`, on two architectures, gave the same 81 pictures of the window, but
for a cursor or the line around a field.

**With the page "Conversation" a whole run has passed on both architectures.** All runs above are from
before it, with 77 to 81 pictures. The ones below were all on 25 December 2026, on working trees with more
changes than this page. On x86_64 and the small screen at a load of 34, the walk by keys passed. The walk by
mouse failed in `mouse-last`: the click on the last order came before the picture of the end of the drag,
and chose the order that was still shown there. That was a fault of the check, and now it waits. On aarch64
and the small screen at a load of 67 the walk went on to `mouse-copy` and failed there, as no menu opened.
That was a fault of the check too: it pressed the middle button. In the monitor of QEMU `mouse_button 2` is
the right one and 4 the middle one, though its help says the opposite. On x86_64 the walk by mouse later
failed in `mouse-label`. That was the check as well: `keys-label` was taken after **Backspace** and before
**End**, with the caret still at the start of the field. Now it waits for the caret at the end. The steps of
the whole walk as it is now were played on the host against the same app, on both sizes of the window,
without `windowd` and the terminals. There was a picture after each single key and each move. All 252 points
and comparisons were right there, and no picture that is compared later could be taken too early. On aarch64
a run then failed in the launcher: the letters came before it asked for them, and **Return** took another
row. Now it waits for the field. One run on x86_64 came to step 890 and ended at the limit of 320 s, as the
Mac was busy. So the limit is 480 s now. After that whole runs passed, the large screen in 304 s on aarch64
and in 362 s on x86_64.

**The dialog over the password** came after all runs above, with the steps `keys-help`, `keys-help-still` and
`keys-helped`. They passed on x86_64 and aarch64 on 25 December 2026. Their points were read from pictures that the app made on the host, in both sizes.

**Time from an edit to its picture on the screen**, as `windowd` logs it (`edit_to_shown`), in
milliseconds. The medians are the lowest and the highest of the first four passing runs on x86. These
are times of an emulated processor on a busy Mac. They say which window is slow beside another,
not how fast Sumi is on a computer.

| Window | Medians | Longest |
| --- | --- | --- |
| Terminal, 720x440 | 87 to 143 | 534 |
| Print Shop, 800x600 | 162 to 199 | 422 |
| Print Shop, 1912x1138 | 667 to 822 | 1174 |

In the large window a person sees each letter late.
