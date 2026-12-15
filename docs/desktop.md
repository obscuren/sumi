# Running the Sumi desktop

This checkout contains a graphical acceptance image. The normal boot
still starts the text consoles. Each graphical launch seeds a fresh
Kura disk. The graphical desktop does not use the persistent disk of
`cargo xtask run`. Files and account changes made in this guest will
be lost on the next launch.

## Start a session

From the repository root, with the project toolchain and QEMU installed,
run `cargo xtask desktop --login`. Add `--large` for 1920×1200. The
default is 1280×800. Interactive login uses the accounts, groups and
passwords in this worktree's Git-ignored `conf/accounts.local`. Provide
at least one account in the [normal account format](../xtask/src/accounts.rs).
A missing, invalid or empty file stops the launch. Restart the VM with
the same command after changing the file.

The graphical login and the five console logins share the same account
service. Enter your username, press Enter, type the password and press
Enter again. The greeter uses the US keyboard layout and accepts Tab
and pointer clicks.

The greeter owns the display until login completes. Ctrl+Alt+F1 through
F5 switch to text consoles. Ctrl+Alt+F6 returns to the graphical session.
Ctrl+Alt+F12 shows the system log. Escape during startup also selects
the log. Switch back to F6 to continue.

| Action | Keys or control |
|---|---|
| Open a new Suzuri terminal | Super+Enter, the Sumi menu or Programs |
| Search installed entries | Super+Space, type a name, Enter |
| Review a shell command | Super+Space, Tab, type a draft, Enter. Fude waits for a separate Enter to run it. |
| Switch windows | Hold Super, press Tab and release Super |
| Go to a workspace | Super+1 through Super+4 |
| Send a window to a workspace | Super+Shift+1 through Super+Shift+4 |
| Snap, maximise or restore | Super with an arrow key |
| Toggle fullscreen | Super+Shift+F |
| Minimise | Super+M |
| Close a window | Super+Esc then C |
| Disconnect an unresponsive surface | Super+Esc then X. Unsaved work may be lost. |
| Copy or paste a terminal selection | Super+C or Super+V |
| Interrupt a command | Ctrl+C |
| Reclaim the terminal from a pixel borrower | Super+Backspace |
| Link a text console to this desktop | Ctrl+Alt+G, then 1 through 5. Choose 0 to revoke or Escape to cancel. |
| Lock the desktop | Ctrl+Alt+L |
| End the desktop session | Ctrl+Alt+Q, then Enter. Escape cancels. |

One linked console can launch windows on this desktop. Both logins
must be yours. Lock and logout revoke the link. Ordinary commands do
not require a link. If logout is waiting for an application, return
to the session to save work or explicitly confirm force quit. A timeout
cannot make that decision for you.

## Try an application

Suzuri is an ordinary Rust application in a **Sumi App Bundle**.
The broker opens `/boot/applications/Suzuri.app` in its private view.
Fude in a terminal cannot browse `/boot`. Use the `app` commands below.
The planned system-wide [bundle directory](hierarchy.md) is `/applications`.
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

The desktop currently admits **two ordinary top-level window families**
alongside the four shell roles. The last command opens a second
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

## Preferences

The optional home file `~/.sumi-desktop` accepts these independent
settings. Both default to off.

```ini
primary=on
reopen=on
```

Primary selection permits middle-click paste between terminals.
Reopen restores up to two verified terminal placements at the next
login after normal logout. Shell commands, scrollback and existing
processes are never restored. The optional `~/.sumi-appearance`
file uses [the drawing library's parser](../user-std/sumi-gfx/src/appearance.rs).
For example, `seal=972921` changes the shell accent on the next login.
Malformed files use defaults. Protected forms retain their system style.

## Repeat the checks

The scripted `--login --headless` and `cargo xtask test` graphical boots
use only `shelltest` and `guest` from [the test account file](../user/testconf/accounts).
They use separate disks and never load `conf/accounts.local`.

| Command | Scope |
|---|---|
| `cargo xtask desktop --login --headless` | Authentication, real shell, two users, five text logins, console link, reboot and restore |
| `cargo xtask desktop --terminal --headless` | Terminal internals, shell jobs, borrowing, C and Rust lifecycle traces |
| `cargo xtask desktop --headless` | Window server, isolated apps, widgets, optional permissions and shell replacement |
| `cargo xtask desktop --faults --headless` | Supervision, stalled services, loss of display and console recovery |
| `cargo xtask desktop --control --headless` | Console-only comparison |
| `cargo xtask test --jobs 4` | Full project regression |

The default desktop command without `--login` exercises the isolated
window tests. The editor, gallery, extension and reader tests are
separate from the authenticated system application. Files, Settings,
Notes and the rest of the product suite belong to Phase 10. See the
[release review](desktop-release.md) for measured limits and open work.
