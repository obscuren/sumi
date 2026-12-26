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
| Open an app | Super+Space or Sumi → Launch…, type a part of its name, Enter. [More on this](#open-an-app) |
| Switch windows | Hold Super, press Tab and release Super, or click on the window in the bar. What you type from then on waits for the new window, for up to 10 seconds. On a very busy computer it can be lost, and more than 64 keys are always lost. It is lost too if the desktop needs longer than 2 seconds to find out which window you chose. **After something was lost, nothing you type counts until you have let go of all keys and typed nothing for half a second**, so that Enter does not run half a line. If you see the old window for longer than 2 seconds, wait for the new one before you type on. |
| Scroll | Turn the mouse wheel over a terminal, a list or a part of a window that has a scroll bar. In a menu of the panel it moves the choice. The launcher's list does not take the wheel yet: use the arrow keys. |
| Go to a workspace | Super+1 through Super+4 |
| Send a window to a workspace | Super+Shift+1 through Super+Shift+4 |
| Snap, maximise or restore | Super with an arrow key. The square title bar button toggles maximise and restore on resizable windows. |
| Resize | Drag a frame border or corner. |
| Toggle fullscreen | Super+Shift+F |
| Minimise | Super+M or the line button in the title bar |
| Window menu | Right-click the title bar or press Super+Esc. Use the arrows and Enter, click a row or press the letter beside it. The menu shows only what you can do with the window now, so its rows vary. A letter always does the same, also if its row is not there. Escape cancels. |
| Move to the next workspace | Window menu, then W. The last workspace wraps to the first. |
| Close a window | Super+Esc then C. **Then type nothing for half a second.** What you type at once does not go to the window behind it, and nothing counts until you have paused. The same holds if you close the window another way, or if it closes by itself. A dialog that closes leaves the keys with the window of the same program, so there you can type on. |
| Disconnect an unresponsive surface | Super+Esc then X. Unsaved work may be lost. Then type nothing for half a second, as after a close. |
| Select text in a terminal | Drag with the mouse. The selection stays with its text while a program goes on printing, also when you scroll. It also stays when you go to another window, but the single character that a mere click marks does not. It ends when that text changes or is gone, when you type or paste, and when the window gets another number of columns. With another number of rows it stays if all of its text is still there. A text of more than 32 KiB cannot be copied, and its selection ends with any output, when you scroll and with any other size of the window. **What is selected and in view is what a terminal tells the assistant** when you ask about its window, with the title and the folder. So a password or a key that you selected is told too. No other output is told. (The assistant cannot read windows yet.) |
| Copy or paste a terminal selection | Super+C or Super+V. What you type right after a copy or a paste waits until the desktop has answered, Ctrl+C too. It waits at most until 2 seconds after the copy or paste, and not for more than 64 keys. If the text of a paste is not there by then, it is left out together with everything you typed after it, Ctrl+C too, so that Enter does not run a line without its text. Only Super+C still copies what is selected. **After a paste that did not work, wait half a second before you type on.** Until you have paused that long, what you type is left out too, Ctrl+C too, and so is a key that you still hold down. If you only want to stop, press Ctrl+C again and again until it works. If nothing you type appears, go to another window for a second and come back. A new Super+V works at once. **If a copy or a paste did not work, a strip at the edge of the terminal says so** for two seconds, and as long as what you type is left out. It also says if something you typed was left out. It says "Nothing was copied." too if nothing was selected. Windows of apps have such a strip as well. There a click on it takes it away. |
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

If the computer is so busy that the desktop falls behind, what you type and click waits, and
it arrives in order. The desktop can wait for about 500 keys. The repeats of a key that you
hold down, clicks and turns of the wheel need some of that room too. If it is full, or if
the keyboard or mouse stops working for a moment, everything that waited is lost. It is lost
too if you switch to a console, lock the desktop or are asked something before the desktop
has caught up. If the whole computer stands still while you type, the keyboard itself has little
room. With eight letters, four capitals or four arrow keys it is full, and all that you typed
meanwhile is lost, the eighth letter or the fourth arrow included. A key that you hold down fills
it too: an arrow key after about 0.3 seconds, a letter after about half a second. That key
then does nothing until you let it go.

After each of these losses no key counts until you have let go of all keys and typed nothing for
half a second, so that Enter does not run a line with its middle missing. If you go to
another screen or answer a question meanwhile, the half second begins when you can see the
line again. A stuck letter key does not matter any more after 10 seconds. Clicks count at
once. Before you press Enter, look at the line. Ctrl+Alt+L and the keys that switch consoles
always work at once. The same holds if one program is too busy to take what you type, and
for a text console that falls behind.

What you type also goes nowhere if no window has the keyboard, or if you have called the
[launcher](#the-launcher) and it does not show yet. There too, nothing counts before you have typed nothing for
half a second. So wait until you see a window before you type into it. If no launcher comes, press
Escape. Then you can type into the window in front again. Without that it takes 10 seconds if there
is no launcher, and 2 minutes if there is one that does not show.

A window that opens by itself while you type gets nothing of your line. Until you can see it,
you type into the window that you see. If that has just closed and the screen still shows it, what
you type goes nowhere. After that nothing counts before you have typed nothing for half
a second. The same holds when a window goes and you type on: the end of a line does not
run in the next one, also if that window was the launcher and it went by itself. You need not
wait if you choose what comes next before you type on: with Super+Tab, the bar, Super+Space,
Super+Enter or another workspace, or by pulling [the sheet](#the-sheet) open or shut. If you
click while you type, the last letter before the click can be lost, and then the half
second counts. So it does for a letter that you type after Escape while a menu of the bar still
shows. A click on a window does not end the half second.

When you start an app with Super+Space or in the Sumi menu, or a terminal with Super+Enter,
you can type as soon as the window shows. What you type before that goes nowhere. Then
wait half a second before you go on. But if no window has come half a second after your last key or
click, you type into the window in front again, also if the new one still comes. So wait until you
see the new window. A click on an icon in the bar can also cost you half a second of typing.

A stuck Shift, Ctrl, Alt or Super key can hold back everything you type after such a loss.
Press it once and let it go.

The same half a second counts when something you type into goes away by itself: a password
prompt that is withdrawn, or a question whose time is over. What you are still typing
then does not go to the window or console behind it. If you closed it yourself, you can
type on as soon as the box is gone from the screen. What you type while the desktop still
starts goes nowhere, and the half second counts after that as well.

It counts too when Sumi asks you something while you type: for a password, for a
permission, which file to open or save, or whether to log out. **The question takes no key
until it has been on the screen for half a second and you have let go of all keys and typed
nothing for half a second.** What you type before that is dropped, so the end of a line
cannot answer it. After the first key that counts, type as fast as you like. If the first
letter of your password does not show as a dot, wait a moment and type it again. What you
typed before may be a part of a line in the window or console behind the question. So if
you began too early, type nothing for half a second after the question has closed too.
Click a button no sooner than half a second after the question appears. The login screen
and a lock from the Sumi menu wait in the same way. After Ctrl+Alt+L, Ctrl+Alt+Q and
Ctrl+Alt+G you can go on as soon as you see the form.

If the desktop takes in nothing at all for 10 seconds while you type or move the
mouse, it is closed with all its windows, and what you have not saved is lost.
You then see a text console. What you type goes there after you have typed nothing for
half a second. Until then you can switch to a console yourself.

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

A `TextEditor` or a `Password` shows at most 60 letters at once, also in a
wide window. With `.grow(1)` it takes all of the room. In a `Column` that makes
it higher too. For one line over the whole width put it in a row:
`Row::new(field.grow(1)).grow(0)`.
A `TextEditor` can have [labels in front of its
text](developers/kami/text-and-fields.md#put-labels-in-a-field) that a person can take away.

Put what may not fit in a `Scroll`, or rows of text in a `FileTree`. A `Text`
is always one line. A `Paragraph` wraps, so it is for a longer text, and people can
[select and copy](developers/kami/text-and-fields.md) it. `Paragraph::rich` shows code
and lists in it, and `.large()` gives it larger letters. `Split::at` keeps the place
of a divider in your app. See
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
A Kami app answers when the desktop asks for a program that may read windows. Only Kokoro may. See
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

With this version of Sketch running, type `tell Sketch` in a Suzuri
window to list the action. `tell Sketch double 21` prints `42`. Use
`str=21` when an action expects text. Do not name an action `quit` or
`activate`, since every app has those two already. A scalar string
result can contain up to 4096 UTF-8 bytes. If delivery is uncertain,
check what happened before repeating the command. Use the lower-level
activation API for actions carrying document handles.

To describe a command to an assistant or a screen reader, explain it with
`Spec::explain`, name its arguments with `Spec::argument` and give it the
name of the action with `Spec::exported`. Export the method first. This
gives nobody the right to call it. See
[Describe a command](developers/kami/describing-your-window.md#describe-a-command).

For a file open, declare accepted types under `[files]` and register
`App::on_document`. [Open files in your app](developers/applications/file-types.md)
shows both and explains how to define a type of your own.
The [Edit implementation](../apps/Edit/src/main.rs)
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
You can also type `open Edit` in Suzuri (Super+Enter).
The system copy lives in `/applications/Edit.app`.

Rebuilding refreshes the copy in `/sys/share/applications` and leaves
installed apps alone. An existing disk can be without Edit. Boot the updated
desktop image and look in Suzuri first.

```sh
ls -d /applications/Edit.app ~/applications/Edit.app
```

If `ls` prints one of the two paths, Edit is there. Do not copy it again.
`cp` overwrites it without asking, and the files saved inside it can then no
longer be reached. To replace it, see
[Move your files out of Edit](#move-your-files-out-of-edit). If `ls` says
`not found` for both, install Edit.

```sh
cp -r /sys/share/applications/Edit.app ~/applications
open ~/applications/Edit.app
```

An app is installed by copying its folder. Look first whether it is there
already, since `cp` overwrites it without asking. Copy it to `~/applications`
for your own account, or with `sudo` to `/applications` for everybody. A
program that `sudo` starts cannot read your home folder. For an app that you
have there, follow the steps in
[Install an app for everybody](users/applications/install-apps.md#install-an-app-for-everybody).
There is nothing to refresh. Every account has `~/applications`. An older
account without it gets it when it next starts a desktop session.

Files saved inside an app cannot be reached once the app is replaced,
removed, renamed or moved. Read
[Install, replace or remove an app](users/applications/install-apps.md)
before you do that. To replace an app, first make sure that you have the new
one. Then remove the old copy with `rm -r` and copy the new one. To remove an
app, use `rm -r` alone.

An application whose `app.toml` names an icon does not start while that
file is missing. Kokoro does not list it then, and the launcher shows `Check code, libraries and icon`.
A copy that runs already is not affected.

If the same app is in both folders, name one by its path, as in
`open ~/applications/Edit.app`.

### Open an app

Press Super+Space. Kokoro, the assistant, comes down from the top of the screen. Type a part of the
name. The apps that fit are listed above the line, with the best one next to it. That one is marked, and Enter opens the marked
one. You can type all of that at once, without looking: `te` and Enter opens a terminal. **Up** and **Down**
mark another row, and a click on an app opens it. F2 makes the marked app a favourite, or ends that. The
Sumi menu shows the favourites, until you log out.

The top row, `Ask Kokoro “…”`, asks the assistant instead. **Down** goes there at once from the best app. If no app fits, your words are a question too.
[What goes along with a question](users/assistant/asking-a-model.md#the-window-of-kokoro) shows
before you send it. The right side of a row says what it is. `Your own app` is one from `~/applications`.

The panel closes as soon as you have chosen an app, and what you type next is for that app. If it could
not start, Kokoro says why when you open it the next time. Super+Space or Escape closes the panel without
opening anything.

Kokoro lists apps only. For a command of the shell, open a terminal.

### The launcher

The launcher comes only if Kokoro is missing, ends or hangs. Super+Space then opens it, and it does
all of the following.

The launcher opens with `Looking for programs` and then shows its list. You
can type a name at once. Press Enter only when the list is there. Before that,
Enter closes the launcher and starts nothing.
The launcher highlights matching letters in SemiBold and shows the origin.
Shift+Enter puts a command for the selected app in Suzuri without running
it, such as `open /applications/Edit.app` or
`open ~/applications/'My App.app'`. Read it and press Enter there to run it.
An app whose name has unusual characters gets no such command.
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

### See what apps may do

In a Suzuri window, `security apps` shows what each app may do. `allowed`
and `denied` list the answers that Sumi remembers. `live` lists what a
running app can do now. A dash means nothing. For example, after
remembering both requested permissions, the test application has this row
while running.

```text
home Glaze.app allowed=geometry,desktop denied=- live=geometry,desktop
```

Save your work in an app before you reset its permissions. The desktop ends
an app if a permission cannot be taken back in time.
`security apps reset Glaze geometry` forgets the answer for `geometry` and
takes that permission from the running app. Its `desktop` permission stays.
Name `geometry`, `desktop` or `overlay`, or none of them to reset all three.
An app that is replaced or changed loses all its answers and has to ask
again. See
[See and take back what apps may do](users/applications/app-permissions.md).

To open an existing file from Suzuri, type `open notes.txt`. Sumi picks the
app by the type of the file, or asks if several fit. To name the app
yourself, use `open -a Edit notes.txt`. The app must accept the file's type,
or plain text for a type that is a kind of text. A file of an unknown type
can go to any app that you name, if that app opens files at all. The command
prints nothing if the file opened, and says why if it did not. A script is
opened as text and never run.

Edit gets the file itself, but can only read it, and shows it under its own
name. Save does not change that file. It creates a copy in Edit's private
storage. The Open panel browses private folders. Super+O in the main window
requests a protected file selection in `~/documents`.

`open`, `tell` and `security apps` work only when you type them in a Suzuri
window. They do not work on a text console, in a script or with `sudo`. See
[Open files and start apps](users/applications/open-files.md) and
[Control a running app](users/applications/control-apps.md).

### Move your files out of Edit

An application built before files arrived with their names cannot open
them with `open`. This includes a copy of Edit installed from an older
build, since rebuilding leaves installed apps alone. If it is running,
`open` says that it was built for an older Sumi, and it keeps its unsaved
text. If it is not running, it ends at once and `open` says that it ended
before it took the file. Super+O does nothing.

To open files with it, replace it once with a bundle built with the current
SDK. For Edit, that is the one in `/sys/share/applications`. Installing the
same old bundle again does not help.

**Export your files before you replace the application.** Files saved
inside an application are in its private storage, which belongs to one
account and one installation. The replacement is a new installation with
empty storage. After that, no command reaches the files of the old one.
For the copy in `/applications`, this is true for every account. Everybody
who saved files in it must export them before anybody removes it.

If you replaced Edit already and its old window is still open, do not quit
it. See [If the app was still open](users/applications/install-apps.md#if-the-app-was-still-open).

For Edit, do this in the old copy, in each account:

1. Run `ls ~/documents` in Suzuri. If the directory is missing, run
   `mkdir ~/documents`. Export fails without it. Otherwise note the names
   that are listed. An export can replace a file with the same name, so use
   only names that are not in the list.
2. In Edit, open one private file. Look in the folders of the Open panel
   too, since private files can be in folders.
3. Press Ctrl+Shift+S in the main window, type a short printable ASCII name
   without a leading dot, then press Super+S and approve. Use a different
   name for each file. Edit reports `Copy saved in ~/documents/NAME` when it
   worked. If it reports `Copy unconfirmed`, look in `~/documents` first.
4. Close the tab once its file is exported. Edit holds eight tabs, so you
   need the room for the next file. If it asks about unsaved changes, choose
   **Discard** only if you have exported that tab. Otherwise choose
   **Cancel** and export it first. **Save** would write to the old private
   storage.
5. Repeat steps 2 to 4 for each private file and each tab with unsaved
   changes. Edit saves and exports up to 96 KiB per file.
6. Run `ls ~/documents` and check that every file is there.
7. Quit Edit. If it asks about unsaved changes, answer as in step 4.

If a file is missing or cannot be exported, stop here and keep the old
installation. You can still open its private files in it. For another
application, use its own way to export files.

Only then replace the copy. `rm` does not ask and cannot be undone, so check
the path. Do not leave out `rm -r`. Without it, `cp` puts the new files
between the old ones. The new copy has to ask again for any permission that
you gave the old one. Edit also loses its place among the favourites in the
Sumi menu. To put the new copy back, press Super+Space, type its name and
press F2 while it is marked.

Type the three lines as one command, with Enter after each `&&`. If `ls` does
not find the new copy, nothing is removed. If `rm` or `cp` fails, put right
what the message says. If the old copy is still listed by `ls`, type the
three lines again. If it is gone, type only the `cp` line. The new copy in
`/sys` stays there.

For the copy in `~/applications`:

```sh
ls -d /sys/share/applications/Edit.app &&
rm -r ~/applications/Edit.app &&
cp -r /sys/share/applications/Edit.app ~/applications
```

For the copy in `/applications`, once every account has its files and has
quit Edit. In a Suzuri window, Sumi asks for your password twice. On a text
console it does not ask again for five minutes after you allowed a `sudo`, so
`rm` can then start at once:

```sh
ls -d /sys/share/applications/Edit.app &&
sudo rm -r /applications/Edit.app &&
sudo cp -r /sys/share/applications/Edit.app /applications
```

### Read a desktop log

Use `cargo xtask desktop-report LOG` to summarise a desktop serial log.
Frame timings cover client read and conversion, then submission to the
display acknowledgement. Samples are grouped by process, which can own
several windows. The report treats clock reversals over 10 ms as separate
segments and reports only observed resource peaks and drains.

See the [editor guide](../apps/Edit/README.md) for keys and test commands.

## Try an application

Suzuri is an ordinary Rust application in a **Sumi App Bundle**.
The broker opens `/boot/applications/Suzuri.app` in its private view.
Fude in a terminal cannot browse `/boot`. Use the commands below.
The system-wide [bundle directory](hierarchy.md) `/applications` is mounted.
The broker still pins the boot copy of Suzuri as the trusted bootstrap terminal.
See [its manifest](../user-std/suzuri/Suzuri.app/app.toml),
[the event loop](../user-std/suzuri/src/client.rs) and
[the delegate client](../user-std/windowtest/src/application.rs).
The latter is an acceptance fixture. New applications can use a
delegate or drive the same dispatcher with an explicit loop.

Draw your window without waiting for the keyboard. The first `Focus` always says that the
window does not have the keys (in C, `SUMI_BECAME_KEY` has not come yet). It can have them
only after a frame has shown it. A program that waits for them before it draws waits for ever.
You can ask for the text of the keys before that. An app that follows `Activity` hears there
that its window has the keys just after the `FrameDone` of the first frame.

From Fude in Suzuri, list the running apps, see what apps may do, and open
another terminal.

```sh
tell
security apps
open Suzuri
```

The 8 GiB graphical login profile admits five ordinary applications
alongside the shell. Its window budget allows six roots in total. The
small fixture keeps two families. Use
`SUMI_DESKTOP_MEMORY_MIB=1024 cargo xtask desktop --login --headless`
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

Primary selection permits middle-click paste between terminals. A middle click
pastes what you marked last, in whichever terminal that was. An older selection
can still be marked in another terminal.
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

With `--no-motion` the desktop jumps to its new place instead of sliding there. The isolated
window walkthrough and the test-account graphical image use it, so their pictures and clicks do
not depend on the time. The walkthrough switches motion on only for the ten slides that it
measures.

For a matched sample run `cargo xtask desktop --headless` at the default
resolution. In the disposable walkthrough the foreground test client
draws 32 consecutive frames, snaps left, draws 32 more and restores.
The walkthrough repeats with timing disabled for that client. Look for
`redraw 32 callbacks` and `resize callback` in the output. The client
measures from just before commit to handling the matching FrameDone
in guest microseconds. The two resize lines in each pass measure the
resized frame after painting. These figures exclude input and paint time.
The terminal walkthrough separately rejects any client frame timing line.

With `--frame-timings` each slide of the desktop writes one line, such as
`slide of 12 frames in 301 ms, painted in us: 2100 1900`, with one number for each frame.
The time counts from the first frame to the end of the last. The numbers are the time
`windowd` took to paint, without the time that the display needs.

It also writes `sheet shown after 120 ms` each time that the panel at the top opens. That is the time from the key,
or from the pull at the edge, until the first picture that the program made after it is on the screen. `launcher shown after 120 ms` is the same for
the launcher.

Five other lines of `windowd` say what became of a window. The first three come at
most once for a launch. In them, `launch 7` is the number of the launch.

| Line | Meaning |
|---|---|
| `launch 7 got no memory for a picture of 1912x1138 (2125 pages)` | The window keeps its old picture and asks again. |
| `launch 7 waits for the seat with its first picture` | The program is ready while another console is in front or the screen is locked. Its window comes after the return. |
| `retired launch 7 (closed its window)` | The program is gone from the desktop. The reason is in brackets, such as `connection closed`, `read no messages` or `no memory for its messages`. With `said no hello in time` it never got as far as asking `windowd` for a window. With `no answer in time` the session's broker ended it: the program was not ready 8 seconds after its start, not counting the time in which the desktop was not on the screen, or it did not answer a request within 8 seconds. At a log-out or a shutdown that time counts too. |
| `sheet drew nothing for 3 s` | The program of the sheet did not answer Super+Space or a pull at the edge. It loses its place, and the next one that takes the key gets the press. |
| `sheet closed without a picture` | The program of the sheet had no picture a second or more after the sheet was opened, and asked to close it. Kami does so after 2 seconds without memory. The program runs on, and the next Super+Space tries again. |

When an app asks for the clipboard after a copy, a cut or a paste, `windowd` writes
what became of that press, such as `clipboard: paste allowed 12 ms after its press`
or `clipboard: paste refused, its press does not count any more`. The line names no
program and no text. If a paste brings nothing, this can tell why. But a paste that
was allowed can still bring nothing, for example if the clipboard is empty, and one
that the app never asked for has no line.

## The sheet

`windowd` can bring one program down from the top of the desktop as a sheet. The
windows then make room below it, and get their places back when it goes. The program needs
a place of its own, which only the session's broker can take, so an ordinary app that asks
is told `UNAVAILABLE`. The broker, `appd`, takes it for Kokoro, the assistant.

Kokoro starts with the desktop and waits, closed. Super+Space opens and closes it, and you can pull it down by the
upper edge of the screen. It comes as one line, and gets higher when it finds apps or you ask something. The app whose title fits best is next to the field. Among equally good ones Sumi's own terminal is first, then your favourites. Escape stops
an answer, and closes the sheet if none runs. If you have not seen what came of an answer, it opens with that. In the menu of its name, **Move to a window** makes an
ordinary window of it. When you close that, Kokoro goes back to the top and runs on. `ps -a` shows
it from the login on, and asks for your password first. [The user
page](users/assistant/asking-a-model.md#the-window-of-kokoro) says how to use it.

**This is new.** On 25 December 2026 `kokoro-check` passed on x86 and aarch64, in QEMU: it came down as one line, was
moved to a window, and went back to the top when that was closed. A question was asked in the panel, its edge was dragged up while the
answer ran, and the next opening showed that answer. On 26 December 2026 the checks of the login, of opening files and of
Edit passed on both, with Kokoro in the launcher's place: they open their apps with it. `starter-check` passed on both days. Not run in Sumi yet: a lock while an
answer runs, and F2 in Kokoro. No check in Sumi opens the details of an app in the launcher any more, with F2 there. If Kokoro is
missing, ends or hangs, [the launcher](#the-launcher) opens your apps. The rule is in
[invariants](invariants.md) D7j, and `cargo xtask starter-check` is its check. [The sheet in
Kami](internals/kami/sheet.md) has the program's side.

The rest of this section is about what `windowd` can do. In the walkthrough of `cargo xtask desktop --headless` a test program goes through all of it.
Look for `sheet moved 10 times over 2 windows, places as before` in the output, and at
the pictures `sheet-*.ppm` beside the disk image. The rules are in
[invariants](invariants.md) D7e, D7i, D7n and D7t.

The program with that place can take Super+Space, if the launcher has not. The key then opens
and closes the sheet, or brings it forward if it is an ordinary window. What you type right
after it waits for the sheet, at most 64 keys, and goes to no other window. If the sheet draws
nothing for 3 seconds after `windowd` has opened it, `windowd` ends its place. Then, and with a
65th key, all of it is lost, and nothing counts before a pause of half a second, as after a
switch of windows. What you type is lost too if the sheet does not show for 10 seconds because
another window covers it, but then it keeps its place. Escape or a click on a window ends the wait. Locking the screen closes the
sheet.

Such a program must draw a new picture at every `Configure`, also if the size is the same as
before. Super+Space sends one when it opens the sheet, unless the last one still has no
answer, and only a picture made after it counts. A program that compares sizes and skips it is
taken for hung after 3 seconds. One that gets no memory for the picture has to ask for `CLOSED`
before that, and keeps its place. `windowd` ignores this in the first second. Kami asks after 2 seconds. A closed Kokoro
has no memory ready, as Kami gives it back until the sheet opens.

The desktop slides down in 0.3 seconds when the sheet comes, and back when it goes. You can type
and click meanwhile. The sheet has a handle at its lower edge. Drag it to change the height, or
to the top to close the sheet. When it is closed, you can pull it down by the upper edge of the
screen: the first 14 lines of the empty desktop, or the first 4 over a maximised window. Let go
in the upper 33 lines and it closes. Down to line 169 it takes the low height that its program
last asked for, and further down it stays where you let go. The windows always keep at least 205
lines above the bar.

A program hears of its new size once, when the slide begins. If it draws slowly, the part of its
window that it has not drawn yet stays empty in the colour of a window, also for a moment after
the slide.

If the program says that the person has opened an app in it, the sheet closes, and what they type next is
for the window of that app. `windowd` believes this only if a Return or a click went to the sheet just before.

If you press Super+Space while neither Kokoro nor the launcher is ready, as at login,
the press is kept for 10 seconds and the one that comes opens. What you type
meanwhile goes to no window, until you press Escape or click on a window. Then pause for half
a second before you type on.

In the walkthrough, `sheet got every letter` says that the letters typed right after the key
arrived in order. A second test program hangs on purpose: `sheet drew nothing for 3 s` must
follow, and then `sheet shows the owed press` from the program that takes its place. Its
`sheet still open after its time` says that it was not taken for hung as well. That program
then ends with its sheet open, so no window has the keys and no button in the bar is pressed
(`sheet-full-nobody.ppm`). Escape gives them back to the window behind (`sheet-full-gone.ppm`).

With two windows behind it the sheet also slides ten times with motion on, and the mouse drags
the edge to each position. The fixture has memory for two windows, so there are not three at
1920x1200 either. An F is typed during a slide and another one during a drag. The sheet has to
get each, and the window in front would tell of it. Look for `sheet slid 10 times`, for the ten
lines `slide of` before it, for `sheet got the letter of a slide`, `sheet was dragged to its
runner` and for `sheet was dragged everywhere, places as before`. How long a frame takes is only
recorded, and fails nothing. See [the times](graphics-validation.md#the-slide-of-the-desktop).

## Repeat the checks

The scripted `--login --headless` and `cargo xtask test` graphical boots
use only `shelltest` and `guest` from [the test account file](../user/testconf/accounts).
They use separate disks and never load `conf/accounts.local`.

| Command | Scope |
|---|---|
| `cargo xtask applications-check --arch aarch64` | Eight boots at 8 GiB covering installation, exchange, consent, two accounts, catalogue overflow, replacement, policy write failure, a window that gets no memory for a bigger picture (the test app `Full`), and logout under a desktop volume quota. Repeat with `x86_64` |
| `cargo xtask elements-check` | Print Shop, a test app of Kami, used by keys alone and by mouse alone at 1280x800 and 1920x1200. [How it works and what it shows](engineering/kami/element-checks.md) |
| `cargo xtask kokoro-check` | Kokoro, the assistant, with a fake model that keeps each question. It opens Kokoro, which reads the terminal's window, also when it comes back to the front, and shows that this asks nothing. Then it asks a question in the panel, closes the panel while the answer runs, and finds the answer when it opens again. It also types `te` and Enter at once after Super+Space, which has to open a terminal. At the end the fake model asks which windows are open, and looks into one that nobody sees. [The fake model and what the check has](engineering/assistant/model-checks.md#kokoro-check) |
| `cargo xtask starter-check` | Three boots with a login: with Kokoro, which waits closed, opens with Super+Space, starts a terminal, and is ended with `tell` so that the launcher comes. Closing the launcher starts a new Kokoro, and that one, which nobody opened, does not hold up the log-out. Then without `Kokoro.app`, where a command from the launcher has to be a line in a terminal that has not run; and with a Kokoro that hangs, so that the launcher has to come in its place. The first boot leaves `processes.png` with the output of `ps -a`, which has the memory of Kokoro. All three passed on x86 and aarch64 on 26 December 2026 |
| `cargo xtask open-check --arch aarch64` | Two boots of one disposable disk. They type the commands of [the install guide](users/applications/install-apps.md) that install and replace an app, for everybody and for the user alone, and the one that removes it for everybody. They also cover `open` with a choice between two apps, an older home, what `open`, `tell` and `security` refuse, and a lock during a permission question. Repeat with `x86_64` |
| `cargo xtask desktop --login --headless` | Authentication, real shell, two users, five text logins, console link, reboot and restore |
| `cargo xtask desktop --terminal --headless` | Terminal internals, shell jobs, borrowing, C and Rust lifecycle traces |
| `cargo xtask desktop --headless` | Window server, isolated apps, widgets, the sheet, optional permissions and shell replacement |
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
