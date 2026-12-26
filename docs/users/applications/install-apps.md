---
title: Install, replace or remove an app
description: Copy an app to install it, for yourself or for everybody, and keep your files when you replace it.
audience: users
subsystem: applications
topic: install-apps
status: current
verified_at: "72c06d98600b8e70e88f9f47e1fe89d4dc8943d1"
order: 10
sources:
  - user-std/tools/src/bin/cp.rs
  - user-std/tools/src/bin/rm.rs
  - user-std/tools/src/bin/mkdir.rs
  - user-std/tools/src/bin/chmod.rs
  - user-std/tools/src/bin/sudo.rs
  - user-std/privd/src/lib.rs
  - user/conf/policy.conf
  - user/conf/services-system.conf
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
  - user-std/appd/src/system.rs
  - user-std/appd/src/files.rs
  - user-std/kokoro/src/apps.rs
  - user-std/kokoro/src/view.rs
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

There is nothing else to run. Kokoro, which **Super+Space** opens, and `open` find the app by
themselves. Only install apps that you trust.

**Two names are taken.** `Suzuri.app` and `Kokoro.app` are for apps that come with Sumi.
In `/applications` an app with such a name does not show up and cannot be started. In
`~/applications` it can, but it opens no files, and `open` needs its full path, as in
`open ~/applications/Kokoro.app`. Give your app another name.

If your own app is in `/applications` as `Kokoro.app`, it no longer starts. An administrator can
give its folder another name, and it then starts as a new app, without the files that were saved
inside it: they stay on the disk, but nobody can reach them from the app any more. So get the files
out of such an app before you update to a Sumi that keeps the name.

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

You can also press **Super+Space**, type the app's name and press **Enter**. The app
is listed above the line that you type in. `Your own app` at its right means that this copy
is in `~/applications`. If your app is not there, press **Escape** and then **Super+Space** again.

![Kokoro's panel at the top of the screen, above a terminal. The letters dit are typed in its field. Above the field, Sumi Edit is marked, with Your own app, press Enter at its right. The row above it is Ask Kokoro dit, with no model at its right.](assets/install-kokoro.png)

**Figure 1. A new app in Kokoro, on an x86 test build.** A copy of Sumi Edit has just come to
`~/applications`. Part of the name is enough to find it. This test build has no model to ask, which the
line at the top says. You can open apps without one.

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

### Before you copy for everybody

A program that `sudo` starts cannot read your home folder. So the app goes to
`/applications` by way of `/tmp`. Every account can put things in `/tmp`. That is why
you first make a new folder of your own there. No other user can add, replace or remove
anything in it. But a file that everybody may write stays open to everybody in the copy.

- **Close the app's files to other users first.** Otherwise somebody else could change
  a file that everybody may write, in `/tmp` and later in `/applications`. This takes
  that right away and does no harm if there is no such file:

  ```sh
  chmod go-w ~/downloads/Sketch.app/* ~/downloads/Sketch.app/*/*
  ```

  It covers the app's folder and the folders in it. If those hold more folders, add a
  path with one more `/*`. It leaves out files whose names begin with a full stop.
- **The name must be new.** If `mkdir` says `exists`, the folder can belong to somebody
  else. Do not use it and do not remove it. Choose another name.
- **Your folder's name goes in every line.** The commands here use `sketch-install`.
- **`sudo` does not always ask.** In a Suzuri window you get the admin box each time.
  Type your password there, or press **Esc** to stop. On a text console, Sumi does not
  ask again for five minutes after you allowed a `sudo`. The command then starts at
  once. So check every path before you press **Enter**.
- **There is a size limit.** All that one account has in `/tmp` can be about 64 MiB.
  A larger app cannot be installed for everybody this way.

### Copy it for everybody

Type the three lines as one command. After `&&` at the end of a line, press **Enter**
and go on with the next line. Nothing runs before the last line is complete. If one
part fails, the parts after it do not run.

```sh
mkdir /tmp/sketch-install &&
cp -r ~/downloads/Sketch.app /tmp/sketch-install &&
sudo cp -r /tmp/sketch-install/Sketch.app /applications
```

![The box Administrator permission says that sudo wants to run cp -r /tmp/sketch-install/Sketch.app /applications as root. Below are the user shelltest, an empty password field, and the buttons Cancel and Allow. The screen has a red border.](assets/install-admin-box.png)

**Figure 2. The admin box for the last line, on an ARM64 test build.** It names the
program and the paths. Check that they are the ones you typed before you give your
password.

If you see a message, go to
[If the copy for everybody stops](#if-the-copy-for-everybody-stops). If not, the app is
in `/applications`. Now remove your folder:

```sh
rm -r /tmp/sketch-install
```

### If the copy for everybody stops

This is for a new app and for a replacement. Starting again is always safe, as long as
you still have the new version in `~/downloads`:

1. Remove your folder with `rm -r /tmp/sketch-install`. **Leave this step out if `mkdir`
   failed, or if the machine has restarted.** A folder of that name can then belong to
   somebody else, since a restart empties `/tmp`.
2. Put right what the message says.
3. Start again at [Install an app for everybody](#install-an-app-for-everybody). Its
   first command shows whether the app, or a part of it, is in `/applications`. If it
   is, go to [Replace the copy for everybody](#replace-the-copy-for-everybody).

Do not repeat only the last line. It can fail on files that the first try left behind.
After a restart it could install what somebody else has put in `/tmp`.

| Message | What to do |
| --- | --- |
| `sudo: rm: cancelled` | You pressed **Esc**, and the old app is still there. If you do not want to go on, do only step 1. |
| `sudo: cp: cancelled` | You pressed **Esc**, and the app is not in `/applications`. If you were replacing it, nobody has it now, so do all the steps. |
| `no space`, with a path in `/tmp` | Remove what you no longer need from `/tmp`. If that is not enough, the app is too large for this way. Until there is room, no app starts for you. |
| `sudo cp` may not read a file, or others cannot start the app | Only you may use that file. In `~/downloads`, run `chmod a+rx` on the app's program and `chmod a+r` on any other file it names. |

## If an app does not start

`open` says what is wrong, and Kokoro does not list an app that cannot start.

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
- **Kokoro finds no app at all,** and takes every name for a question. Run
  `ls -l ~`. A plain file called `applications` there, instead of a folder, leaves
  Kokoro without any app until you rename or remove that file.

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
it back afterwards, press **Super+Space**, type its name and press
**F2** while it is marked.

### Replace your own copy

Type the three lines as one command, with **Enter** after each `&&`. If `ls` does not
find the new version, the old copy stays.

```sh
ls -d ~/downloads/Sketch.app &&
rm -r ~/applications/Sketch.app &&
cp -r ~/downloads/Sketch.app ~/applications
```

If `rm` or `cp` fails, the app in `~/applications` is not complete. The new version is
still in `~/downloads`. Put right what the message says. Then look with
`ls -d ~/applications/Sketch.app`. If it prints the path, type the three lines again.
If it says `not found`, type only the `cp` line.

### Replace the copy for everybody

First read [Before you copy for everybody](#before-you-copy-for-everybody). Then type
the four lines as one command. The old copy is removed only after the whole new version
is in your own folder in `/tmp`.

```sh
mkdir /tmp/sketch-install &&
cp -r ~/downloads/Sketch.app /tmp/sketch-install &&
sudo rm -r /applications/Sketch.app &&
sudo cp -r /tmp/sketch-install/Sketch.app /applications
```

If you see a message, go to
[If the copy for everybody stops](#if-the-copy-for-everybody-stops). If not, the new
version is in `/applications`. Now remove your folder:

```sh
rm -r /tmp/sketch-install
```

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
