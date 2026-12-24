# Running the Sumi desktop

## Start a session

Run `cargo xtask` or `cargo xtask run` with the project toolchain and QEMU
installed. Both use the graphical profile on the native architecture.
Use `cargo xtask run --large` for 1920×1200 instead of 1280×800.
Interactive ARM runs automatically probe HVF on Apple Silicon. Use
`cargo xtask run --console` for text login on the same guest disk. Choose
the other guest with `--arch x86_64` or `--arch aarch64`. Each worktree
keeps separate persistent disks in `run/disk.img` for x86 and
`run/aarch64/disk.img` for ARM. See [running ARM](arm64.md) for firmware,
acceleration and isolated tests.

If a save fails, keep the document open and
[check storage](users/kurafs/space-and-alerts.md). A warning can appear
while another session waits for approval. For a host refresh that reports
`NoSpace`, [check the refusal](administration/kurafs/space-and-alerts.md).
The guest can still start with the previous system.

Stop other users of the image before inspecting an existing disk.
To skip the ordinary host refresh, use
[`cargo xtask run --recovery`](kura.md#start-the-independent-recovery-console).
Holding Shift during an ordinary start selects recovery after the host
has had the opportunity to refresh the system. The
[recovery menu](users/kurafs/independent-recovery.md) offers a read-only
damage check. Detailed reports require a current administrator’s password.

For a [preserving reinstall](administration/kurafs/independent-recovery.md#reinstall-from-the-running-build)
add `--install-media` to the recovery launch. Save important files first.
The next normal login identifies the one-time trial. Host refresh stays
off while the decision is pending. Only Keep changes the default.

For development account seeding, provide at least one account in the
[normal account format](../xtask/src/accounts.rs) in this worktree's
Git-ignored `conf/accounts.local`. The disposable x86 desktop with
`--login` uses that file. A persistent `run` needs no host credentials.
Scripted login checks use disposable accounts. Editing the host file does not reset accounts or
passwords already stored on Kura. Use the guest's account tools for changes.

See the [KuraFS operator guide](kura.md) for `kura --help`, space usage,
saved versions, quotas and cleanup in Fude.

**Kura Stage 5 B requires a new development disk.** The layout changed
to `0x0001_0005`. An earlier disk will return `Unsupported`. Use the
matching older build to access its contents. There is no migration tool.

**KuraFS 6L-1 requires a new development disk too.** A pool made before the
installation record (pool feature bit 1) is refused in every mode and left as
it is (owner ruling Q10); no tool upgrades or recreates it. Copy off anything
wanted with an older build, move the disk to a safe place, then make a new run
disk (`cargo xtask --arch x86_64 kura-image --run`, or `cargo xtask --arch aarch64 kura-image
--run`) and copy it to `run/disk.img` or `run/aarch64/disk.img`:

```bash
cargo xtask --arch aarch64 kura-image --run &&
  mkdir -p run/aarch64 &&
  cp -n target/sumi/aarch64/run-disk.img run/aarch64/disk.img
```

On x86 the image is `target/sumi/run-disk.img`. New run disks
are 512 MiB so the initial desktop system fits in one atomic refresh.
A new `kura-image --run` waits for you to
[create the first administrator](users/kurafs/independent-recovery.md#create-the-first-administrator)
in Sumi. Press **Ctrl+Alt+F1** for setup, then **Ctrl+Alt+F6** to return
to graphical login. Use `--run --seed-accounts` only for development
when you want the local accounts instead. Use `--run --console` for a
disk without Edit. Every disk that `kura-image --run` makes lists one language
model in `/etc/models.toml`: a server on port 8081 of the Mac that runs Sumi. If no
server is there, nothing else changes. If another program listens on that port and
answers as a model server does, it gets the questions. Remove the entry if you have no
model server. The disposable disks of `cargo xtask
desktop` and of the tests do not have it. For a run disk that you have already,
[add it by hand](administration/assistant/setting-up-models.md#add-the-model-server-of-the-computer-that-runs-qemu).
`--first-boot` explicitly requires a fresh setup
image and cannot be combined with `--seed-accounts`. These options
apply when making a disk. They do not reconfigure a retained disk.
If `kura-image --run` finds an older, smaller staging image, it leaves it
alone and reports an error. Back up the staging image before adding
`--fresh` to replace it. This does not resize or migrate a disk in `run/`.
Keep the original disk safe and stop QEMU before switching disks.
The 128 MiB `kura-image` without `--run` is for Kura boot checks.

On an eligible healthy run disk, an ordinary interactive `run` first brings the sealed `/sys` up to the new build
(all or nothing, before QEMU starts, and silently when it is already current).
If the disk has a Kura partition but this build cannot open it, `run` leaves it
in place, prints that `/sys` was not refreshed and why (for a pool from before the
installation record, how to recreate the disk), and attaches it as found for the guest to handle. With QEMU stopped, use `cargo xtask kura-check
run/disk.img` on x86 or `cargo xtask kura-check run/aarch64/disk.img` on ARM for a read-only check. For a fresh development pool, move
the original disk to a safe location first. `run` never makes a disk: with none
at that path it attaches nothing and prints how to make one (`cargo xtask
--arch x86_64 kura-image --run`, or `--arch aarch64 kura-image --run`, then copy the image
there). If a refresh runs out of space on an undersized disk, xtask reports
the sizes. An empty `/sys` cannot start normal services. The disk stays
attached for recovery.

On x86, `cargo xtask desktop --login` uses a fresh, disposable disk
with your local accounts. On ARM, interactive `desktop --login` uses
the same persistent disk as `run`.
Add `--large` for 1920×1200 instead of 1280×800. The scripted
`desktop --login --headless` profile uses test accounts.

The graphical login and the five console logins share the same account
service. Enter your username, press Enter, type the password and press
Enter again. The greeter accepts Tab and pointer clicks. F8 cycles the layout shown in the bar
and switches between US QWERTY and US Dvorak. Switching preserves
the username and focus but discards a partial password. A fresh login
or lock starts in US QWERTY. This selector affects the greeter only.

The greeter owns the display until login completes. Ctrl+Alt+F1 through
F5 switch to text consoles. Ctrl+Alt+F6 returns to the graphical session.
Ctrl+Alt+F12 shows the system log. Escape during startup also selects
the log. Switch back to F6 to continue.

| Action | Keys or control |
|---|---|
| Open a new Suzuri terminal | Super+Enter or Sumi → Terminal |
| Search installed entries | Super+Space or Sumi → Launch…, type a name, Enter |
| Review a shell command | Super+Space, Tab, type a draft, Enter. Fude waits for a separate Enter to run it. |
| Switch windows | Hold Super, press Tab and release Super. What you type right after waits for the new window. If it takes longer than 2 seconds or is more than 64 keys, it is lost. Wait until you see the window before you type on: until then, keys can go to the window in front or be lost. |
| Scroll | Turn the mouse wheel over a terminal, a list or a part of a window that has a scroll bar. In a menu of the panel it moves the choice. The launcher's list does not take the wheel yet: use the arrow keys. |
| Go to a workspace | Super+1 through Super+4 |
| Send a window to a workspace | Super+Shift+1 through Super+Shift+4 |
| Snap, maximise or restore | Super with an arrow key. The square title bar button toggles maximise and restore on resizable windows. |
| Resize | Drag a frame border or corner. |
| Toggle fullscreen | Super+Shift+F |
| Minimise | Super+M or the line button in the title bar |
| Window menu | Right-click the title bar or press Super+Esc. Use the arrows and Enter or click a row. Escape cancels. |
| Move to the next workspace | Window menu, then W. The last workspace wraps to the first. |
| Close a window | Super+Esc then C. What you type once it is gone waits for the window behind it. If that window takes longer than 2 seconds after C or you type more than 64 keys, all of it is lost. What you type before that goes to the window that is closing, and what follows can be lost. If the program asks a question first, or you close the window with the mouse, wait until you see the window behind it before you type. |
| Disconnect an unresponsive surface | Super+Esc then X. Unsaved work may be lost. What you type once it is gone waits for the window behind it, as after a close. What you type before that can be lost. |
| Select text in a terminal | Drag with the mouse. The selection stays with its text while a program goes on printing, also when you scroll. It ends when that text changes or is gone, when you type or paste, when you go to another window and when the window gets another number of rows or columns. A text of more than 32 KiB cannot be copied. |
| Copy or paste a terminal selection | Super+C or Super+V. What you type right after a copy or a paste waits until the desktop has answered, Ctrl+C too. It waits at most until 2 seconds after the copy or paste, and not for more than 64 keys. If the text of a paste is not there by then, it is left out together with everything you typed after it, Ctrl+C too, so that Enter does not run a line without its text. Only Super+C still copies what is selected. **After a paste that did not work, wait half a second before you type on.** Until you have paused that long, what you type is left out too, Ctrl+C too, and so is a key that you still hold down. If you only want to stop, press Ctrl+C again and again until it works. If nothing you type appears, go to another window for a second and come back. A new Super+V works at once. |
| Interrupt a command | Ctrl+C |
| Reclaim the terminal from a pixel borrower | Super+Backspace |
| Link a text console to this desktop | Ctrl+Alt+G, then 1 through 5. Choose 0 to revoke or Escape to cancel. |
| Lock the desktop | Sumi → Lock or Ctrl+Alt+L |
| End the desktop session | Sumi → Log out or Ctrl+Alt+Q, then Enter. Escape cancels. |

If a paste fails in another app, such as Edit, you can go on typing at once.
But Return, buttons and most shortcuts do nothing until half a second after the
window has shown that the text is missing. So nothing is sent without it.

If a window grows and there is not enough memory for the bigger picture,
it keeps the old picture, with an empty area beside it. The program goes
on, and so does what runs in a terminal, but you do not see anything new.
The picture follows by itself when memory is free again, for example when
you end a large program in that terminal.

One linked console can launch windows on this desktop. Both logins
must be yours. Lock and logout revoke the link. Ordinary commands do
not require a link. If logout is waiting for an application, return
to the session to save work or explicitly confirm force quit. A timeout
cannot make that decision for you.

## Shut down or restart

Choose **Sumi → Shut down…**, then **Shut down** or **Restart**. Check the action
in the protected password box and enter your password to confirm. Escape
cancels the request. Both actions use the same policy as `sudo`.
On the login or lock screen, choose **Shut down…** and supply an administrator’s
name and password in the protected dialog. Choose the desired power action.

From Fude in Suzuri or on a text console, use any of these commands.

| Command | Result |
|---|---|
| `sudo shutdown now` or `sudo poweroff` | Shut down immediately |
| `sudo reboot` or `sudo shutdown -r now` | Restart the same VM and disk |
| `sudo shutdown +5 Save your work` | Schedule power-off in five minutes and announce it on the text consoles |
| `sudo shutdown -r 22:30` | Restart at the next local 22:30 |
| `sudo shutdown -c` | Cancel a pending schedule |

With no time, `shutdown` defaults to one minute. A new schedule replaces
the previous one. The desktop clock and text console status row show the
countdown. The schedule belongs to the machine and survives logout.

At the deadline, an open desktop gives apps a chance to save. If the
protected dialog lists blockers, Escape returns you to the session. F
followed by Enter explicitly forces the exit and can lose unsaved work.
A desktop that is just logging in, locking or logging out declines
shutdown. Try again a moment later. If you lock the desktop just as a
shutdown starts and an app holds it up, the shutdown is called off and
the desktop locks.

From the lock screen, an administrator can shut down over another
user's locked session. If its apps close cleanly, the session ends
without being unlocked. If an app holds the shutdown up, perhaps because
of unsaved work, the dialog says so. Switching to another console, or losing
the display, keyboard or mouse, calls the shutdown off at that point.
Escape returns to the lock screen. F
followed by Enter forces the exit and discards that user's unsaved work.
The dialog does not name the apps, and the desktop stays locked and hidden.
A shutdown started elsewhere, such as one scheduled from a console, is
called off instead if an app of a locked session holds it up. Any
shutdown that apps hold up for two minutes is called off.

Once the service stop begins, the log screen shows progress. Let Sumi
close Kura and power off. Closing the QEMU window yourself cuts power.

## Build a Rust application from the host

Start in the Sumi checkout with the same prerequisites as
`cargo xtask desktop --terminal --headless`. Build the Cargo plugin and
put its directory on your shell's search path. The generated crate uses
local paths to this checkout's Sumi and Kami libraries. Keep the checkout
in place while working on the app.

```sh
cargo build -p xtask --bin cargo-sumi
export PATH="$PWD/target/debug:$PATH"
cd "$(mktemp -d)"
cargo sumi new Sketch
cd Sketch
cargo sumi run
cargo sumi bundle --release
```

Edit `src/main.rs` to change the [Kami window](../user-std/kami/examples/hello.rs).
Choose a unique reverse-domain ID in `app.toml` before distributing the
bundle. Keep the executable at `bin/<Cargo package name>`. Project names
start with an ASCII letter, end with a letter or digit and may contain
hyphens or underscores. The limit is 63 characters.

Both commands build an optimized static PIE for the native guest by default.
Pass `--arch aarch64` or `--arch x86_64` to either. As with other Cargo
builds, use trusted projects and dependencies. Build scripts execute on
the host. Only the resulting application runs in the disposable guest.

`cargo sumi run` boots a fresh test desktop, submits the app through appd
and waits for the application window to close. Use `cargo sumi run --headless`
to request the normal window close automatically. Personal accounts and
Kura disks are outside this run. The temporary guest data disappears
after the run. The project and build cache remain on the host.

`cargo sumi bundle --release` prints the path to the completed directory,
for example `target/aarch64-unknown-sumi/release/Sketch.app`. It includes
`app.toml`, the executable, the declared icon and files under `resources/`.
The guest reads these assets under `/resources`. Keep sources, hidden
files, links and Cargo metadata out of the resource tree. The packager
allows 256 resource entries and 16 MiB of assets. The main executable
must fit appd's 8 MiB launch limit. Rebuilding replaces the previous
output for the same application only after validation. If you change
the application ID, move the old output aside first.

### Build a Kami form

Use `MenuBar::item` for the menus in a `MenuBar`. Bind each `Checkbox` to a
Boolean and give related `Radio` buttons distinct choices with the same
selection binding. Put the choices of one question in a `Row` or `Column` of
their own, with the question as its `.label(...)`. Only a reader gets the
label, so show the question in a `Text` too. `Progress::new` takes a
percentage. Use `Text::status` with `Status::Ok`, `Status::Warn` or
`Status::Error`. A button can show its default ring with
`.default_button(true)` or stay visibly pressed with `.pressed(true)`.

`Tab::new(id, name, page.binding())` is the name of a page. A click on it
puts its `id` in `page`. The open tab has the colour of paper, and along its
top edge a line in the colour of its text. It needs no `.pressed(true)`.
Your app shows the page below the tabs itself. A tab has no menu of its own.
For documents add `.context_menu(Menu::standard_document)`, with Save, Close
and Close Others. Each is grey until the tab or a view around it takes the
command with `.on_command(...)`: `Command::Save`, `Command::Close` and
`Command::Custom("kami.close-others".into())`.

Use `Password::new(key, label)` with a stable key. The field draws one
bullet per grapheme. Resolve the key with `Scene::id` and pass the
resulting control ID to `Scene::take_secret` to take the value and clear
the field. Keep the returned value out of logs and clipboard data.

Put what may not fit in a `Scroll`, or rows of text in a `FileTree`. A `Text`
is always one line. A `Paragraph` wraps, so it is for a longer text. `Split::at`
keeps the place of a divider in your app. See
[Scroll, and show thousands of elements](developers/kami/long-windows.md).
For rows with columns, sorting or several selected rows use a `Table`, with a
`StatusBar` below it. See [Show rows in a table](developers/kami/table.md).

A field takes every text that your app gives it. It shows `�` for control
characters. Of a text that takes more than 4096 bytes as it is drawn it
shows the beginning and is read-only. See
[Limits that remain](developers/kami/long-windows.md#limits-that-remain).

Put a question in a `Dialog`. As long as it is in the window, nothing
behind it can be used. See
[Ask in a `Dialog`](developers/kami/clicks-and-keys.md#ask-in-a-dialog).

Several clicks and keys can come before the next picture. Give a `.key(...)`
to each row that stands for something and to each prompt, and ask before
something is lost that cannot be brought back. See
[What a click or a key is for](developers/kami/clicks-and-keys.md).

The elements say what they are and hold when a reader asks for a
description of the window. Add what they cannot know with `.describe(...)`,
`.required(true)`, `.busy(true)`, `.thing(...)` and, for a `Drawing`,
`.shows(...)`. On the root view, `.subject(...)` says what is selected and
`.open_thing(...)` what is open. Keep a part to the app with `.private()`.
A Kami app can answer when it is asked, but nothing on the desktop asks yet. See
[Describe your window](developers/kami/describing-your-window.md).

Field values use JetBrains Mono. Labels use IBM Plex Sans. The simple
text renderer falls back to IBM Plex Sans Arabic and a bitmap subset
of GNU Unifont for kana, basic Han characters and Hangul syllables.
It does not shape contextual Arabic forms. See the [font sources and
subset instructions](../assets/fonts/cjk.py).

### Register commands and actions

In Kami, `App::command` registers a local UI command. For an operation
that a shell may invoke, declare a typed action in the bundle manifest
and register the matching method with `App::export`. For example, the
[Sketch acceptance client](../xtask/src/sdk/fixtures/sketch.rs) declares

```toml
[actions.double]
description = "Double an integer"
arguments = ["integer"]
result = "integer"
caller = "user"
```

With this version of Sketch running, `app actions Sketch` lists the
export. In the authenticated Suzuri shell, `app send Sketch double 21`
prints `42`. Use `str=21` when an action expects text. A scalar string
result can contain up to 4096 UTF-8 bytes. If delivery is uncertain,
check what happened before repeating the command. Use the lower-level
activation API for actions carrying document handles.

To describe a command to an assistant or a screen reader, explain it with
`Spec::explain`, name its arguments with `Spec::argument` and give it the
name of the action with `Spec::exported`. Export the method first. This
gives nobody the right to call it. See
[Describe a command](developers/kami/describing-your-window.md#describe-a-command).

For a file open, declare accepted types under `[files]` and register
`App::on_document`. The [Edit implementation](../apps/Edit/src/main.rs)
validates the supplied selection and updates the same model the window
renders. The handler may reject the request before the first paint.
While a `Dialog` is open in the main window, no file comes, except the
one that the app was started to open.

### Exchange text between primary windows

Super+C, Super+X and Super+V use the desktop clipboard. What somebody
types right after them waits for the desktop's answer, and you need
[no code for that](developers/kami/clicks-and-keys.md#copy-cut-and-paste).
For a custom drawing, use `View::on_clipboard` and `View::on_text_checked`. To offer
opaque bytes with a plain fallback, use `View::on_rich_clipboard` and
`kami::ClipboardSelection::rich`. Accept rich data explicitly with
`View::on_rich_paste`. Validate the entire untrusted payload before
changing the document. Each representation is limited to 48 KiB.

For a drag, attach `on_text_drag` to a `Drawing`. The selection callback
receives the primary press in local coordinates. Return `None` outside
the draggable selection. Supply the actual secrecy flag to
`kami::DragText::new` and choose `kami::DragOperation::Copy` or
`kami::DragOperation::Move`. Keep the callback free of side effects.
Kami can call it again before supplying data and before removal. Change
the revision whenever the selection changes. The removal callback must
only remove the matching revision.

Use `on_window_text_drop` on the root view to accept plain UTF-8 anywhere
in the primary window's client area, even while the source retains focus.
Return true only once the destination has published the data. Refuse a
move if publication cannot complete synchronously. A failed transfer or
lost confirmation can leave both copies. Users must trust the app they drag to.
Offer only Copy if a false receipt would be unacceptable. The source
cannot identify the destination. The broker authenticates the receipt but
cannot verify the contents of another application's model.

[Sketch](../xtask/src/sdk/fixtures/sketch.rs) and
[Paper](../xtask/src/sdk/fixtures/paper.rs) exercise these APIs in
`cargo xtask applications-check`. They use in-memory text. This path
does not transfer file handles or delete files. A client using the
lower-level Rust API must call `Clipboard::enable_move_drops` before
accepting moves through `Clipboard::receive_exchange`. Older endpoints
and Suzuri remain copy-only.

## Install and open an application

On a new interactive desktop disk, press Super+Space, type `Sumi Edit`
and press Enter. Both x86_64 and AArch64 desktop images made with
`kura-image --run` or [blank installation](administration/kurafs/independent-recovery.md#install-on-a-new-blank-disk)
include Edit. So does the disposable interactive x86_64 login desktop.
You can also run `app run --system Edit` in Suzuri (Super+Enter).
The system copy lives in `/applications/Edit.app`.

Rebuilding refreshes the install source on `/sys` and leaves installed apps
alone. On an existing disk without Edit, run the following in Suzuri after
booting the updated desktop image.

```sh
app install /sys/share/applications/Edit.app
app run --home Edit
```

For a local installation, use the path to a copy already
on the guest. The example assumes a copy in the current directory.

```sh
app install Edit.app
app list
app info --home Edit
app run --home Edit
```

Install copies files into `~/applications` and refuses an occupied name.
Use `app remove --home Edit` to remove that installation. This leaves its
private data in place. The system location is `/applications`. The
`--system` option selects that location and still requires write access.
For example, in the applications-check fixture, use
`sudo fude -c 'app install --system /sys/share/test/Sketch.app'` for a trusted
bundle at that location. The admin shell manages files only. Use
`app refresh` after a manual copy or a change inside a bundle. If two
installations share a name, specify the origin for info, run and removal.
The launcher highlights matching letters in SemiBold and shows the origin.
Shift+Enter opens a supported selection as a draft in Suzuri. Review the
command in Fude and press Enter there to run it.
Right-click a result or use Shift+F10
to inspect it. Enter launches the selected result. F2 in the details
view toggles a favourite for the current launcher connection. The Sumi
menu shows these favourites beneath Terminal. The installed system copy
of Sumi Edit is a default favourite. Right-click a favourite to remove it. An
unrelated installation can change the launch key without removing
the favourite. The refreshed catalogue must still verify the same
installation and code. A missing, unavailable or replaced application
loses its favourite. Select the result again after a key change.

Launcher results marked PATH are command suggestions. Select one
and press Enter to review its absolute path in Suzuri. Edit the line
and press Enter there to run it. Suggestions cannot become favourites.
If names collide, use the arrows to choose a row explicitly. The
launcher scans one directory page per session PATH root with a shared
limit of 128 candidate names and 250 ms. Results can be incomplete.
Use Tab to enter a command directly for review.

In an authenticated Suzuri shell, `app permissions` shows remembered
decisions in `allowed` and `denied` and currently active grants in `live`.
A dash means no scopes in that column. For example, after remembering
both requested permissions, the test application has this row while running.

```text
home Glaze.app allowed=geometry,desktop denied=- live=geometry,desktop
```

`app reset Glaze geometry` clears the geometry decision and revokes that
scope on the running installation. Its desktop grant stays in effect.
Reset accepts one of `geometry`, `desktop` or `overlay`. Fude refuses
a reset if the list is incomplete or a name matches multiple installations.
After changing a manifest, run `app refresh` and review permissions again.

To open an existing UTF-8 file from Suzuri, use `app open Edit notes.txt`
with an unambiguous installation. Edit receives a read-only connection
to that file. Save creates a copy in Edit's private storage. The Open
panel browses private folders. Super+O in the main window requests a
protected file selection in `~/documents`.

Fude can remember a handler by its declared media type. For example,

```sh
app default text/plain --home Edit
app open --default text/plain notes.txt
app default text/plain --clear
```

The explicit type comes from the caller. The preference selects one verified
installation, carries no file permission and is stored separately from
grants. A replacement needs a new selection. A failed verification blocks
the open. The original selection can work again once identical code is
verified under the same installation. Up to 64 types can be remembered
per user.

Use `cargo xtask desktop-report LOG` to summarise a desktop serial log.
Frame timings cover client read and conversion, then submission to the
display acknowledgement. Samples are grouped by process, which can own
several windows. The report treats clock reversals over 10 ms as separate
segments and reports only observed resource peaks and drains.

See the [editor guide](../apps/Edit/README.md) for keys and test commands.

## Try an application

Suzuri is an ordinary Rust application in a **Sumi App Bundle**.
The broker opens `/boot/applications/Suzuri.app` in its private view.
Fude in a terminal cannot browse `/boot`. Use the `app` commands below.
The system-wide [bundle directory](hierarchy.md) `/applications` is mounted.
The broker still pins the boot copy of Suzuri as the trusted bootstrap terminal.
See [its manifest](../user-std/suzuri/Suzuri.app/app.toml),
[the event loop](../user-std/suzuri/src/client.rs) and
[the delegate client](../user-std/windowtest/src/application.rs).
The latter is an acceptance fixture. New applications can use a
delegate or drive the same dispatcher with an explicit loop.

From Fude in Suzuri, list the running app and inspect its grants.

```sh
app list --running
app permissions
app run Suzuri
```

The 8 GiB graphical login profile admits five ordinary applications
alongside the shell. Its window budget allows six roots in total. The
small fixture keeps two families. Use
`SUMI_DESKTOP_MEMORY_MIB=512 cargo xtask desktop --login --headless`
to select the small profile. The last Fude command opens a second
terminal. Type `exit` there to return
to the first one. To compile and run a standalone graphical executable,
use the [C Hello source](../user/c/window/hello.c) included in the
acceptance image.

```sh
tcc -o hello /sys/share/examples/hello.c
./hello
```

The new window belongs to the actual child process. Direct execution
does not install the application or give it an installation identity.
A game can request fullscreen using
[`Window::request_fullscreen`](../user-std/sumi-window/src/transport.rs).
The compositor decides whether to grant it. Draw for the confirmed
configuration and respect the user's fullscreen override.

## Play Doom

Press **Super+Enter** to open Suzuri and type `doom` at the Fude prompt,
just as on a text console. The game borrows the terminal's pixel surface.
Quit with Esc, Up, Enter, Y to return to the same shell.

**Sumi → Doom** runs the same executable in a dedicated Suzuri window.
That window closes when the game exits. Session restore never relaunches
the game.

On a new checkout run `cargo xtask fetch-doom` for the pinned engine and
put a line such as `wad = /path/to/doom1.wad` in `conf/doom.local`, pointing
to your own WAD. Restart the guest with `cargo xtask run` to update the
sealed system. Interactive `desktop --login` includes the same game.
The engine checkout, WAD and local configuration stay outside Git.
When either input is absent, xtask reports the skip and the menu omits Doom.

The guest runs `/bin/doom` with the configured file under `/sys/share/doom`
by default. Explicit arguments such as `doom -iwad /path/to/game.wad`
are passed through. With Doom configured, `cargo xtask test` also runs
both Doom boots. Use `SUMI_DOOM_CONF=none` to omit them.

## Preferences

The optional home file `~/.sumi-desktop` accepts these settings. All default to off.

```ini
primary=on
reopen=on
documents=on
```

Primary selection permits middle-click paste between terminals.
Reopen restores up to five verified placements after normal logout.
Terminals have priority. Installed apps can opt in with
`restore_geometry = true` under `[lifecycle]` in their manifest. The
small profile restores up to two terminals. Shell commands, scrollback and existing
processes are never restored.

Document restore also requires `documents=on` and a single-instance
document handler with `restore_documents = true` alongside
`restore_geometry = true`. Set both preferences before launch.
Sumi Edit keeps one clean active private file bookmark in its own
storage. The session record holds a matching nonce. Turning off
document restore skips placements carrying such a nonce. A stale
bookmark cannot reopen a changed file. See the [Edit guide](../apps/Edit/README.md)
for restore limits and protected export to an existing `~/documents`.

The optional `~/.sumi-appearance`
file uses [the drawing library's parser](../user-std/sumi-gfx/src/appearance.rs).
For example, `seal=972921` changes the shell accent on the next login.
Malformed files use defaults. Protected forms retain their system style.

### The status row behind administrator boxes

An administrator box or an application permissions sheet on the desktop is
drawn over a still picture of the desktop, with the system's status row at
the bottom of the screen and a red border. By default that row covers the
desktop's own panel. To draw the row at the top instead while such a box is
up, so the panel stays visible, uncomment this line in `user/conf/console.conf`
and rebuild the image:

```ini
dialog_row = top
```

`dispd` reads the image's `/boot/etc/console.conf` once at start. The values
are `bottom` (the default) and `top`. Consoles, the login screen and the lock
screen keep the row at the bottom either way. A bad value is logged once and
the default stands.

### The clock

The desktop's clock and the consoles' status row redraw once a minute. If the
date is set after they were drawn, they can show the old time for up to a
minute. On a machine without a working hardware clock they count from
1 January 1970. The [administration guide](administration/README.md#date-and-time)
says how to check that.

## Frame diagnostics

Ordinary graphical sessions deliver frame callbacks without writing a
timing line for each frame. The window server accepts `--frame-timings`
as a service startup argument. The isolated window walkthrough and
test-account graphical image select it so scripts can wait for a particular
presentation or resize. The interactive login profile and terminal fixture
omit it. Errors, timeout reports and protocol timestamps are independent
of this option.

For a matched sample run `cargo xtask desktop --headless` at the default
resolution. In the disposable walkthrough the foreground test client
draws 32 consecutive frames, snaps left, draws 32 more and restores.
The walkthrough repeats with timing disabled for that client. Look for
`redraw 32 callbacks` and `resize callback` in the output. The client
measures from just before commit to handling the matching FrameDone
in guest microseconds. The two resize lines in each pass measure the
resized frame after painting. These figures exclude input and paint time.
The terminal walkthrough separately rejects any client frame timing line.

Three other lines of `windowd` say what became of a window. Each comes at
most once for a launch. In them, `launch 7` is the number of the launch.

| Line | Meaning |
|---|---|
| `launch 7 got no memory for a picture of 1912x1138 (2125 pages)` | The window keeps its old picture and asks again. |
| `launch 7 waits for the seat with its first picture` | The program is ready while another console is in front. |
| `retired launch 7 (closed its window)` | The program is gone from the desktop. The reason is in brackets, such as `connection closed`, `read no messages` or `no memory for its messages`. |

When an app asks for the clipboard after a copy, a cut or a paste, `windowd` writes
what became of that press, such as `clipboard: paste allowed 12 ms after its press`
or `clipboard: paste refused, its press does not count any more`. The line names no
program and no text. If a paste brings nothing, this can tell why. But a paste that
was allowed can still bring nothing, for example if the clipboard is empty, and one
that the app never asked for has no line.

## Repeat the checks

The scripted `--login --headless` and `cargo xtask test` graphical boots
use only `shelltest` and `guest` from [the test account file](../user/testconf/accounts).
They use separate disks and never load `conf/accounts.local`.

| Command | Scope |
|---|---|
| `cargo xtask applications-check --arch aarch64` | Eight boots at 8 GiB covering installation, exchange, consent, two accounts, catalogue overflow, replacement, policy write failure, a window that gets no memory for a bigger picture (the test app `Full`), and logout under a desktop volume quota. Repeat with `x86_64` |
| `cargo xtask elements-check` | Print Shop, a test app of Kami, used by keys alone and by mouse alone at 1280x800 and 1920x1200. [How it works and what it shows](engineering/kami/element-checks.md) |
| `cargo xtask desktop --login --headless` | Authentication, real shell, two users, five text logins, console link, reboot and restore |
| `cargo xtask desktop --terminal --headless` | Terminal internals, shell jobs, borrowing, C and Rust lifecycle traces |
| `cargo xtask desktop --headless` | Window server, isolated apps, widgets, optional permissions and shell replacement |
| `cargo xtask desktop --faults --headless` | Supervision, stalled services, loss of display and console recovery |
| `cargo xtask desktop --control --headless` | Console-only comparison |
| `cargo xtask doom-boot` | Fude in Suzuri, the menu shortcut and the text console with test accounts |
| `SUMI_LOGIN_SOAK=1 cargo xtask desktop --login --headless --timeout 450` | After the second boot, alternate the two test accounts for 12 more sessions. Check each terminal redraw, snap, restore, logout and resource drain. |
| `cargo xtask shutdown-boot` | Refusal, cancellation, reboot and an unsynced file read back after power-off |
| `cargo xtask desktop-power` | Session menu, Fude countdown, warm restart, second login and power-off. Restarts from the lock screen: with nothing unsaved, cancelled while an app refuses, and forced |
| `cargo xtask test --jobs 2` | Run the host, kernel and guest tests for one architecture. See [the recorded runs on both architectures](engineering/networking/guest-network-checks.md#housekeeping-23-december-2026). |

The default desktop command without `--login` exercises the isolated
window tests. The editor, gallery, extension and reader tests are
separate from the authenticated system application. Files, Settings,
Notes and the rest of the product suite belong to Phase 10. See the
[release review](desktop-release.md) for measured limits and open work.
