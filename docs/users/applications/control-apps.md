---
title: Control a running app
description: List the apps that run, see what one can do, and tell it to do it.
audience: users
subsystem: applications
topic: control-apps
status: current
verified_at: "f1ef352461e87e769bbb43c74b3ad7729f54df3b"
order: 30
sources:
  - user-std/tools/src/tell.rs
  - user-std/tools/src/desktop.rs
  - user-std/tools/src/specs.rs
  - user-std/tools/tests/tell.rs
  - user-std/sumi-apps/src/talk/tell.rs
  - user-std/appd/src/driver/actions.rs
  - user-std/appd/src/programs.rs
  - user-std/appd/src/lib.rs
  - fude/src/desktop.rs
---

# Control a running app

`tell` talks to apps that are already running. You can show an app's window, ask
it to quit, or use the actions that the app offers.

**Type `tell` yourself, in a Suzuri window.** It does not work on a text console,
in a script, behind an `&`, with `only` or with `sudo`. There it says that it
`has no connection to the desktop`.

## See what runs

```sh
tell
```

```text
Clock, starting
Edit, number 3, /applications/Edit.app
Edit, number 9, ~/applications/Edit.app
Meter, background
```

`starting` means that the app is not ready yet. `background` marks an app that
says it can work in the background. An app has a number and a path only if
another app with the same name runs too.

The terminal is an app as well, so `Suzuri` is in your list. The terminal of the
system never shows a path. Two terminal windows show only their numbers:

```text
Suzuri, number 1
Suzuri, number 3
```

`tell` never starts an app. Use [`open`](open-files.md) for that.

## See what an app can do

Add the app's name:

```sh
tell Meter
```

```text
add integer integer -> integer               Add two numbers
mix integer boolean string string -> string  Mix
pause                                        Pause it
print document                               Print a file
save -> document                             Give the file
activate                                     Show its window
quit                                         Ask it to quit
```

Each line starts with an action. After it come the values that you have to give.
After `->` comes what you get back. The words on the right are the app's own.

Every app has the last two actions. Many apps have no others.

![A Suzuri window beside Sumi Edit. The command tell lists Edit and Suzuri. The command tell Edit lists two actions: activate, Show its window, and quit, Ask it to quit.](assets/tell-list.png)

**Figure 1. The running apps, and what Edit can do, on an ARM64 test build.** Each app
runs once here, so there are no numbers.

Meter is an example and does not come with Sumi. `tell` cannot pass on a
document yet, so it refuses `print` and `save` here.

## Tell it to do something

**Save your work in the app first.** The desktop ends an app that takes a request
and does not answer within 8 seconds. Text that you had not saved in it is then
lost.

```sh
tell Edit activate
tell Edit quit
tell Meter add 19 23
```

The last one prints the answer:

```text
42
```

| Value | How to type it |
| --- | --- |
| `integer` | A whole number, such as `42` or `-7` |
| `boolean` | `true` or `false` |
| `string` | Any text. Use quotes if it has spaces. |

Text that looks like a number, or like `true` or `false`, needs `str=` in front:
`str=42`.

An answer is always one line. A line break in it is shown as `\n`, and other
control characters are shown as codes such as `\u{1b}`. So the text of an app
cannot change your terminal.

If an action has no answer and it worked, `tell` prints nothing.

**`quit` only asks.** If you have unsaved text, the app can ask you what to do
with it. So do not take the end of `tell` as a sign that the app is gone. Run
`tell` again to see that. Straight after `quit` the app can still be in the list. Wait
a moment then and look once more.

## If an app runs more than once

`tell` does not guess. It sends nothing and shows the numbers:

```text
tell: Edit: More than one runs, so nothing was sent. Put --instance and a number before the name:
Edit, number 3, /applications/Edit.app
Edit, number 9, ~/applications/Edit.app
```

If you replaced, moved or removed an app while it was running, the old copy goes on
and still listens to `tell`. **Do not quit it yet, and do not save in it.** Nothing
can reach what you save inside it once it has quit. First copy your text to another
window, as in [If the app was still open](install-apps.md#if-the-app-was-still-open).

Both can also have the same path, for example if you replaced an app while it was
running. The lower number is the older one.

Pick one:

```sh
tell --instance 3 Edit quit
```

## If it does not work

If the message says that nothing was sent or nothing was done, you can safely try
again. The message also says why, for example that the app is not running, that it
has no such action, or that the screen may be locked.

**`It may have happened`** means that the app got your request, but no clear
answer came back. The app may have done it. Look at the app before you try again,
or it could happen twice. `tell` itself never sends a request twice.

**Ctrl+C** stops `tell`. If the app does not have your request yet, the request
is taken back. If the app has it already, the app goes on with it.

The exit status is 0 if it worked, 1 if it did not or if that is not known, and 2
if you typed the command wrongly.
