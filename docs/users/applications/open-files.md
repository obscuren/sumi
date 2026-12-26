---
title: Open files and start apps
description: Open a file in the right app, choose another app, and change what Sumi remembers.
audience: users
subsystem: applications
topic: open-files
status: current
verified_at: "72c06d98600b8e70e88f9f47e1fe89d4dc8943d1"
order: 20
sources:
  - user-std/tools/src/open.rs
  - user-std/tools/src/desktop.rs
  - user-std/tools/src/specs.rs
  - user-std/tools/tests/open.rs
  - user-std/appd/src/open.rs
  - user-std/appd/src/open/tests/
  - user-std/appd/src/opening.rs
  - user-std/appd/src/choices.rs
  - user-std/appd/src/policy.rs
  - user-std/appd/src/files.rs
  - user-std/appd/src/picker.rs
  - user-std/appd/src/driver/picker.rs
  - user-std/appd/src/saving.rs
  - user-std/appd/src/system.rs
  - user-std/dispd/src/state/consent.rs
  - user-std/appd/data/types.toml
  - user-std/sumi-bundle/src/types.rs
  - fude/src/desktop.rs
---

# Open files and start apps

`open` opens a file in the app for its type. It also starts apps.

```sh
open notes.txt
open notes.txt todo.md
open Edit
```

If everything opened, it prints nothing.

![A Suzuri window with the command open notes.txt on the left. On the right, Sumi Edit shows the text of notes.txt. Its bottom line says: Read-only source. Save creates a private copy.](assets/open-edit.png)

**Figure 1. A text file opened in Sumi Edit, on an ARM64 test build.** The bottom line
in Edit says that it cannot change the file itself. See
[how Sumi picks the app](#how-it-picks-the-app).

**Type `open` yourself, in a Suzuri window.** Suzuri is the terminal of the
desktop. `open` does not work on a text console, in a script, behind an `&`,
with `only` or with `sudo`. There it says:

```text
open has no connection to the desktop. Run it directly in a Suzuri window, not from a script or a background list.
```

## File or app?

- A word that names a file or folder here, or has a `/` in it, is a path.
- Any other word is an app. You can leave out `.app`.
- The path of an app in `/applications` or `~/applications` starts exactly that
  copy.

If you have a file called `Edit`, then `open Edit` opens that file. Use `-a` to
say that you mean the app:

```sh
open -a Edit
```

Put quotes around a name with spaces, as in `open "My App"`.

If you mistype a file name, `open` looks for an app of that name too. That is
why it answers like this:

```text
open: missing.txt: There is no such file here, and no missing.txt.app in /applications or ~/applications
```

## How it picks the app

Sumi looks at the end of the file's name, such as `.txt`. If that tells it
nothing, it looks at the start of the contents. Then it uses the first of these
that gives an answer:

1. The app that you named with `-a`.
2. The app that you chose earlier for this type.
3. The app that opens this type. If there are several, `open` asks you.

Some types are a kind of another type. Rust source, for example, is a kind of
plain text. So Edit, which opens plain text, also opens `.rs` files. An app that
opens exactly the file's type comes before one that opens the more general type.
An app that you chose for plain text comes before both, so installing a new
editor does not take your files away from it.

**`open` never runs a file.** `open build.sh` shows the script as text.

An app gets only the file that you opened, and can only read it. It cannot see
the folder or the files beside it. **In Sumi Edit, Save does not change the file
that you opened.** It makes a copy inside Edit. To edit a file in place, use
`kibi notes.txt`.

If the app runs already, that copy normally gets the file. The desktop ends an app
that takes a file and does not answer within 8 seconds, and unsaved text in it is
then lost. So save your work first if an app seems to hang.

## Choose from a list

If several apps fit equally well, `open` lists them and asks. It also asks when
you use `--ask`, which forgets an earlier choice. Here `Sketch` stands for a second
editor that you installed:

```sh
open --ask x.rs
```

```text
x.rs can be opened by:
  1  Sumi Edit, ~/applications/Edit.app, as text/x-rust
  2  Sketch, ~/applications/Sketch.app, as text/x-rust
Which one opens files of that type from now on? 1 to 2:
```

![A Suzuri window with the command open --ask x.rs, the two numbered apps and the question, which waits for a number.](assets/open-question.png)

**Figure 2. The question in Suzuri, on an ARM64 test build.** The question waits
for a number.

The words after `as` are the technical name of the file's type. Here it is Rust
source.

Type a number and press **Enter**. The file opens, and Sumi remembers the app for
all files of that type. Any other answer opens nothing.

If the screen locks meanwhile, the question is still there after you unlock it. You can
then answer it.

To use an app only this time, press **Enter** without a number. Then name the
app:

```sh
open -a Edit x.rs
```

## Change what Sumi remembers

To use an app for a type from now on:

```sh
open -a Edit --always x.rs
```

To forget the choice and pick again, use `--ask`. The old choice is gone as soon as
you see the question, even if you do not answer it.

```sh
open --ask x.rs
```

`--ask` takes one file. It lists every app that can open the file, also those for
the more general type. If only one app can open the file, there is no question. The
file opens in that app.

- The choice is yours alone. Other accounts have their own.
- It stays when you replace the app with a newer version.
- It stops counting while the app is gone, or if a new version no longer opens
  that type. `open` then picks an app as if you had not chosen. If the app comes
  back, your choice counts again.
- For a type that only an installed app defines, your choice also depends on
  that app. If you remove it, the type is gone.

## When an app saves a file in documents

An app cannot write into your `documents` folder by itself. If it wants to save a file there,
Sumi asks you first, in a box of its own with the name of the file. The folder must already exist.
If it is missing, run `mkdir -p ~/documents` in a terminal and ask the app to save again.

- **Save a new file:** press **S**, or click **Save (S)**. To save nothing, press **Escape**.
- **Replace this existing file?** There is a file with that name already. If you press **R**, what
  is in it now is replaced. You can get it back only if Sumi saved an earlier version that has it:
  see [Get an earlier copy of a file](../kurafs/file-recovery.md). Sumi does not save a version at
  every change, so your newest text can be in none. Press **Escape** to keep the file.

Without an answer nothing is saved. After two minutes the box closes.

**Kokoro can only make new files.** If the name is taken, Sumi adds a number before it asks, as in
`Spending by customer 2.csv`. So look at the name in the box: the file gets exactly that one. If
something else gets the name while the box is open, nothing is saved. Kokoro itself asks first, as
[a model that offers a file](../assistant/asking-a-model.md#save-what-the-model-found) shows.

## If a file does not open

| `open` says | What to do |
| --- | --- |
| `The type of this file is unknown` | Name an app: `open -a APP FILE`. Any app that opens files can be named. It can still refuse the file. Edit, for example, takes only text. |
| `No app here opens this type of file` | [Install an app](install-apps.md) that does. |
| `Edit.app does not open this type of file` | Name another app. For a known type, the app must say that it opens it. |
| `Nothing opens folders yet` | Use `ls` or `cd`. No app opens folders in this version. |
| `This app is in both folders` | Name one by its path: `open -a ~/applications/Edit.app notes.txt`. |
| `This app is not in /applications or ~/applications` | [Install it](install-apps.md) first. Apps run only from those two folders. |
| `The desktop refused this` | The message lists possible reasons. If your space in `/tmp` is full, no app can start: remove what you no longer need from `/tmp`. If the screen was locked, unlock it. If the app needs a permission, see below. |
| `The app may have opened this` | Look at the screen before you try again. |
| `was built for an older Sumi` | The app has to be replaced. [Save the files inside it first](install-apps.md#replace-an-app). |
| `ended before it took the file` | Try again. If it happens each time, the app is probably too old. Replace it as above. |

The whole message about a refusal is:

```text
open: x.rs: The desktop refused this. Among the possible reasons: it is not an ordinary file, it changed meanwhile, you did not allow the app what it needs, your space in /tmp is full, or the screen is locked
```

An app can need a [permission](app-permissions.md) before it starts. If you cancel that
question and try again, Sumi asks at most twice for one app in 30 seconds. After that,
`open` is refused without a question. Wait half a minute and try again.

With several files, `open` tries each of them. The exit status is 0 if all of
them opened, 1 if any did not, and 2 if you typed the command wrongly.

`open --help` lists every option. `--read-only` is accepted, but changes nothing
in this version, since apps can only read the file anyway.
