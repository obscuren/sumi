---
title: See and take back what apps may do
description: Understand the question an app asks, see your answers, and take one back.
audience: users
subsystem: applications
topic: app-permissions
status: current
verified_at: "7b6089816d59d4a351db4679db2cdcb0628aade7"
order: 40
sources:
  - user-std/tools/src/security.rs
  - user-std/tools/src/desktop.rs
  - user-std/tools/src/specs.rs
  - user-std/tools/tests/security.rs
  - user-std/dispd/src/state/consent.rs
  - user-std/appd/src/policy.rs
  - user-std/appd/src/driver/inspect.rs
  - user-std/appd/src/driver/catalogue.rs
  - user-std/appd/src/driver/launch.rs
  - fude/src/desktop.rs
---

# See and take back what apps may do

Some things on the desktop need your permission. An app that wants one of them
makes Sumi ask you. Sumi draws that question itself. While it is there, the screen has a
red border, and the bottom row says `app permissions`. The question names the app and
lists what it wants:

| Name in `security` | What the question says |
| --- | --- |
| `overlay` | Draw above ordinary windows without taking input |
| `geometry` | Read all window positions, sizes and stacking order |
| `desktop` | Draw on the desktop behind ordinary windows |

The text under `Explanation supplied by the app` comes from the app. Sumi does not
check whether it is true.

![The box Application permissions over a Suzuri window. It names Glaze, a personal installation, and one permission: Read all window positions, sizes and stacking order. Below are the app's explanation, Place windows side by side, and four buttons: Cancel, Deny, Allow once and Remember. The bottom row says app permissions.](assets/permission-question.png)

**Figure 1. The question for one permission, on an ARM64 test build.** `Personal
installation` means that this copy of the app is in `~/applications`.

| Answer | What it does |
| --- | --- |
| **Cancel (Esc)** | The app does not get it now. It can ask again. |
| **Deny (D)** | The app does not get it. Sumi remembers that and does not ask again. |
| **Allow once (O)** | The app has it until it ends. |
| **Remember (R)** | The app has it, now and the next time it runs. |

The question takes no answer until you can have read it. If you are typing when it appears,
stop and let go of all keys. Half a second later, the first key counts. What you type before
that goes nowhere. A click counts if you press the button half a second or more after the
question appeared.

**Ctrl+C** does not close the question. Press **Esc**, which is the same as **Cancel**.
If you lock the screen or go to a text console, the question closes too, and the app
does not get the permission.

Sumi asks at most twice for one app in 30 seconds, and at most six times for all apps
together. After that, the app is refused without a question. Wait half a minute and try
again.

This question is the only way to give an app a permission. The command
`security` can show your answers and take them back, but it can never give a
permission.

## See your answers

Type this in a Suzuri window:

```sh
security apps
```

```text
home Edit.app allowed=desktop denied=overlay live=-
home Glaze.app allowed=geometry,desktop denied=- live=geometry,desktop
```

- `home` means the app in `~/applications`. `system` means the one in
  `/applications`.
- `allowed` lists what you allowed with **Remember**.
- `denied` lists what you denied.
- `live` lists what the app can do right now, because it is running.
- `-` means nothing.

Something that you allowed once is only under `live`, and only until the app ends.
An app without a line has no permission, and you have denied it nothing. If no app
has a line, you see `No app has asked for anything`.

The list holds the apps that the desktop knows. An app that you only just copied
may not be known yet. Press **Super+Space**, type its name and wait until it
is listed, or start the app. Then look again.

## Take a permission back

**Save your work in the app first.** Sumi ends the app if the display does not
confirm in time that the permission is gone. Unsaved text in the app is then lost.

If a permission question is open while you reset, also one of another app, that
question closes without an answer. The app has to ask again.

Name the app, and the permission:

```sh
security apps reset Glaze geometry
```

Without a permission, all three are reset:

```sh
security apps reset Glaze
```

If it worked, it prints nothing. Sumi has forgotten your answer, also if the
answer was **Deny**. If the app is running, it loses the permission at once, and
normally goes on running. When it wants the permission again, Sumi asks you again.

![A Suzuri window. The command security apps lists system Glaze.app with allowed=geometry. After security apps reset Glaze, which prints nothing, security apps says: No app has asked for anything.](assets/security-list.png)

**Figure 2. The list before and after a reset, on an ARM64 test build.** Here Glaze is in
`/applications`, so its line begins with `system`.

Put quotes around a name with spaces, as in `security apps reset "My App"`. If the
app is in both folders, use its path:

```sh
security apps reset ~/applications/Glaze.app geometry
```

## When Sumi forgets by itself

Your answer belongs to exactly the app that asked. If you replace or update the
app, move it or change its program or `app.toml`, Sumi forgets the answer, and the
app has to ask you again. A copy that is still running loses the permission too.
Sumi also forgets the answers for an app in `/applications` when an app that comes with Sumi takes
its name.

Sumi notices this when it next reads the folders with the apps. It does so when you
open Kokoro with **Super+Space** or start that app. If you only changed a file inside an app,
`security apps` can show the old answers until then.

## If it does not work

`security` alone lists what it can show. That works everywhere. `security apps`
and the reset work only when you type them in a Suzuri window. They do not work on
a text console, in a script, behind an `&`, with `only` or with `sudo`. There they
say `security has no connection to the desktop`.

| `security` says | What it means |
| --- | --- |
| `The screen may be locked` | Unlock the screen and try again. |
| `The desktop knows no Nope.app` | No app of that name is installed, or the desktop has not looked at it yet. |
| `It is not known whether this was reset` | Run `security apps` and look. |
| `The desktop could not store this` | The old answer may still be there. Until you log in again, no app has any of these permissions. Then run `security apps` and look. |
| `The desktop cannot use its list of permissions` | No app has any of these permissions. Log out and log in again. If the message stays, the stored list cannot be read, and the desktop does not repair it. Tell your administrator. |

The exit status is 0 if it worked, 1 if it did not or if that is not known, and 2
if you typed the command wrongly.
