---
title: Install, replace or remove an app
description: Copy an app to install it, for yourself or for everybody, and keep your files when you replace it.
audience: users
subsystem: applications
topic: install-apps
status: draft
order: 10
sources:
  - user-std/tools/src/bin/cp.rs
  - user-std/tools/src/bin/rm.rs
  - user-std/tools/src/bin/mkdir.rs
  - user-std/tools/src/bin/sudo.rs
  - crates/sumi-ramfs/src/lib.rs
  - user-std/ramfsd/src/main.rs
  - user-std/tools/src/open.rs
  - user-std/appd/src/home.rs
  - user-std/appd/src/opening.rs
  - user-std/appd/src/driver/catalogue.rs
  - user-std/appd/src/driver/picker.rs
  - user-std/appd/src/driver/desktop/clients.rs
  - user-std/sumi/src/clipboard.rs
  - user-std/suzuri/src/input.rs
  - user-std/appd/src/programs.rs
  - user-std/sumi-shell/src/launcher.rs
  - apps/Edit/src/main.rs
  - apps/Edit/src/workspace.rs
  - user-std/sumi-bundle/src/code.rs
  - user-std/sumi-bundle/src/installation.rs
  - crates/sumi-kurafs-serve/src/homes.rs
---

# Install, replace or remove an app

An app is a folder whose name ends in `.app`. To install it, copy that folder
to one of two places:

| Folder | Who can use the app | Who can change it |
| --- | --- | --- |
| `~/applications` | only you | you |
| `/applications` | everybody on this machine | an administrator, with `sudo` |

There is nothing else to run. The launcher and `open` find the app by
themselves. Only install apps that you trust.

The examples install an app called Sketch. The name is made up. Use the name of
your app, and the folder where you have it in place of `~/downloads`.

## Install an app for yourself

**First look whether the app is there already.** `cp` does not ask. It overwrites
an app that is there, and you can then no longer reach the files that you saved
inside that app.

```sh
ls -d ~/applications/Sketch.app
```

- If `ls` says `not found`, go on.
- If it prints the path, the app is there. Do not copy.
  Go to [Replace an app](#replace-an-app).

Then copy the app and open it:

```sh
cp -r ~/downloads/Sketch.app ~/applications
open ~/applications/Sketch.app
```

You can also press **Super+Space**, type the app's name and press **Enter**. While
the launcher says `Looking for programs`, wait until it shows the apps. If your app
is not among them, close the launcher and open it again.

Every account has `~/applications`. An older account without it gets it when it
next starts a desktop session. If you delete the folder, make it again with
`mkdir ~/applications` before you copy an app. Otherwise `cp` turns the app
itself into that folder.

## Install an app for everybody

**First look whether the app is there already.** Here `cp` overwrites the app of
everybody. Each account that used it can then no longer reach the files that it
saved inside the app.

```sh
ls -d /applications/Sketch.app
```

- If `ls` says `not found`, go on.
- If it prints the path, the app is there. Do not copy.
  Go to [Replace an app](#replace-an-app).

A program that `sudo` starts cannot read your home folder. So the app goes to
`/applications` by way of `/tmp`. Every account can put things in `/tmp`. That is why
you first make a new folder of your own there. No other user can add, replace or remove
anything in it.

Type the three lines as one command. After `&&` at the end of a line, press **Enter**
and go on with the next line. Nothing runs before the last line is complete. If one
part fails, the parts after it do not run.

```sh
mkdir /tmp/sketch-install &&
cp -r ~/downloads/Sketch.app /tmp/sketch-install &&
sudo cp -r /tmp/sketch-install/Sketch.app /applications
```

- **If `mkdir` says `exists`, the name is taken.** The folder can belong to somebody
  else. Do not use it and do not remove it. Choose another name, and write that name
  in every command here.
- **Sumi asks for your password in the admin box.** Press **Esc** there to stop. The
  app is then not installed.
- **If a copy fails,** see
  [If the copy for everybody stops](#if-the-copy-for-everybody-stops).

Last, remove your folder in `/tmp`. Do this too if you pressed **Esc**. Do not do it
if `mkdir` failed, since the folder is then not yours.

```sh
rm -r /tmp/sketch-install
```

## If an app does not start

`open` says what is wrong, and the launcher shows a short reason.

- **The copy is not complete.** An app does not start while its icon file is
  missing. `open` then says that the app `is missing its executable, its icon
  or a library`. Wait until `cp` is done and try again. If you started the app
  during the copy and something is missing in it, quit it and start it again.
- **`Check app.toml`** means that the app's description is damaged, or made for
  another version of Sumi. Get a new copy and follow
  [Replace an app](#replace-an-app).
- **`Check required permissions`** means that the app needs a permission that
  this Sumi does not know.
- **`This app is in both folders`** means that you have it in `/applications`
  and in `~/applications`. Name the one you want by its path, for example
  `open ~/applications/Edit.app`.

## Replace an app

**Warning: you can no longer reach the files saved inside an app once you replace
it.** Some apps keep files in a private place of their own. Sumi Edit does so for
every file that you save with **Save**. That place belongs to one installed copy
of the app. A new copy starts empty and cannot reach the old files, although they
stay on the disk.

The same happens if you:

- copy a new version over the old one
- change the program or the `app.toml` inside an installed app
- rename the app's folder, or move it, also between `~/applications` and
  `/applications`. Moving it back does not help.

So do these steps in this order:

1. Get your files out of the app. For Sumi Edit, follow
   [Move your files out of Edit](../../desktop.md#move-your-files-out-of-edit).
   For another app, use its own way to export files.
2. If the app is in `/applications`, everybody who uses it has to do step 1 in
   their own account. Each account has its own files in the app.
3. Quit the app, in every account that has it open.
4. Remove the old copy, then copy the new one, with the commands below. `rm` does
   not ask, and you cannot undo it. Check the paths before you press **Enter**. Do
   not leave out `rm -r`. Without it, files that the new version no longer has stay
   behind.

If the app is one of your favourites in the Sumi menu, it loses that place. To put
it back afterwards, find the new copy in the launcher, right-click it and press
**F2**.

### Replace your own copy

Type the three lines as one command. `ls` looks whether the new version is there. If
it is not, the old copy stays.

```sh
ls -d ~/downloads/Sketch.app &&
rm -r ~/applications/Sketch.app &&
cp -r ~/downloads/Sketch.app ~/applications
```

If `cp` fails, the old copy is gone, but the new version is still in `~/downloads`.
Put right what the message says and run the `cp` line again.

### Replace the copy for everybody

Type the four lines as one command. The old copy is removed only after the whole new
version is in your own folder in `/tmp`.

```sh
mkdir /tmp/sketch-install &&
cp -r ~/downloads/Sketch.app /tmp/sketch-install &&
sudo rm -r /applications/Sketch.app &&
sudo cp -r /tmp/sketch-install/Sketch.app /applications
```

If `mkdir` says `exists`, do not use that folder and do not remove it. Choose another
name, and write that name in every command here. If you press **Esc** in the first
admin box, the old copy stays.

If the command stops after `sudo rm -r`, do not remove your folder in `/tmp` yet. It
holds the new version. See
[If the copy for everybody stops](#if-the-copy-for-everybody-stops).

Last, when the new version is in `/applications`, remove your folder. Do this too if
you pressed **Esc** in the first admin box. Do not do it if `mkdir` failed, since the
folder is then not yours.

```sh
rm -r /tmp/sketch-install
```

### If the copy for everybody stops

The message begins with the name of the command that failed. If you pressed **Esc**,
it is for example `sudo: rm: cancelled`.

| What failed | What it means | What to do |
| --- | --- | --- |
| `mkdir` | Nothing has changed. | Choose another name and start again. |
| `cp`, before the admin box | `/applications` has not changed. | Remove your folder in `/tmp`, put right what the message says and start again. |
| `sudo rm`, with `cancelled` or `not allowed` | The old copy is still there. | Remove your folder in `/tmp`. |
| `sudo rm`, with another message | A part of the old copy can be gone. | Run the `sudo rm` line again, then the `sudo cp` line. |
| `sudo cp` | The app is missing or not complete in `/applications`. | Run the `sudo cp` line again. |

This is the `sudo cp` line. It needs your folder in `/tmp`, so do not remove that
folder and do not restart the machine before it has worked:

```sh
sudo cp -r /tmp/sketch-install/Sketch.app /applications
```

If `sudo cp` may not read a file, only you can read that file. Allow it for everybody
in your folder, and run the line again. For example:

```sh
chmod a+r /tmp/sketch-install/Sketch.app/app.toml
```

`/tmp` is kept in memory and has a limit for each account. If the first `cp` says
`no space`, remove what you no longer need from `/tmp`.

### After the change

- The app has lost the permissions that you gave it. It asks you again when it
  needs them. See [what an app may do](app-permissions.md).
- It still opens the types of files that you chose it for, as long as it is in
  the same folder under the same name, and is the same app.

## Remove an app

**Warning: you can no longer reach the files saved inside an app once you remove
it.** Installing the app again does not bring them back. Do steps 1 to 3 of
[Replace an app](#replace-an-app) first.

`rm` does not ask, and you cannot undo it. Check the path before you press
**Enter**.

```sh
rm -r ~/applications/Sketch.app
```

For everybody:

```sh
sudo rm -r /applications/Sketch.app
```

## If the app was still open

If you replaced, moved or removed an app while it was open, its old window stays.
**Do not quit it yet, and do not save in it.** What you save inside it goes to its
old private place. Nothing can reach that once the old window is closed.

Sumi Edit can also no longer export from the old window. It then says
`Copy unconfirmed`. But you can copy the text to a new Edit window:

1. Leave the old window open. If you removed Edit, install it again. The system
   keeps a copy to install in `/sys/share/applications/Edit.app`.
2. Open the new copy by its path, for example `open /applications/Edit.app`. It
   gets a window of its own.
3. In the old window, open the tab with your text. Right-click in the text and
   choose **Select All**. Then press **Super+C**.
4. In the new window, press **Super+V**. The old window has to be open until the
   text has arrived.
5. Check that the whole text is there. One copy can hold 48 KiB. If you select
   more, Edit copies nothing, so copy a long text in parts.
6. Export the text from the new window, as in
   [Move your files out of Edit](../../desktop.md#move-your-files-out-of-edit).
7. Do the same for each other tab, and for each file that you had saved inside the
   old Edit. The old window can still open those files.
8. Only then quit the old Edit. If it asks about changes that you have copied,
   choose **Discard**.

Do not use a terminal window for this. It usually takes only one line at a time.

For another app, look whether it can copy text with **Super+C**. If it cannot, and
it has no other way to give you the text, write down what you need before you quit
it.
