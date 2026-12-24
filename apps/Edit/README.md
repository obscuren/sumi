# Sumi Edit

Sumi Edit is the Rust reference application for Kami UI. Start with
[the app and declarative views](src/main.rs), [the document and tab
commands](src/workspace.rs) and [the bundle manifest](app.toml).
The main window owns the tabs and document lifetime. **New View** opens
another window on the current tab. Up to two additional views can share
the same edits with their own caret, selection and scroll position. Changing
tabs changes the document in all views. Use the main window for commands
and file operations. Project execution is disabled.

Each title bar shows the active filename. An asterisk marks unsaved
changes. Additional windows include a view number. The same titles
appear in the taskbar. The root view sets its caption with Kami’s
`window_title` modifier. Treat the caption as public to authorised
desktop observers. Keep directory paths and document contents private.
Peers without title updates keep the original launch title.

## Build and exercise

From the repository root with the [desktop prerequisites](../../docs/desktop.md)
installed, run

```sh
cargo test --manifest-path apps/Edit/Cargo.toml --locked
cargo build -p xtask --bin cargo-sumi
export PATH="$PWD/target/debug:$PATH"
(cd apps/Edit && cargo sumi bundle --release --arch aarch64)
cargo xtask editor-check --arch aarch64
```

Use `x86_64` for the other guest. The bundle directory is under
`apps/Edit/target/<arch>-unknown-sumi/release/Edit.app`. The headless
check builds its own copy, boots a disposable disk, installs it from
Fude, searches the live launcher and checks saved bytes on remount.

## Editing

| Action | Keys |
| --- | --- |
| New tab | Ctrl+N |
| Save or choose a new private name | Ctrl+S or Ctrl+Shift+S |
| Switch tabs | Ctrl+PageUp or Ctrl+PageDown |
| Reorder tabs | Ctrl+Shift+PageUp or Ctrl+Shift+PageDown |
| Copy, cut or paste within Edit | Ctrl+C, Ctrl+X or Ctrl+V |
| Request desktop text exchange | Super+C, Super+X or Super+V |
| Context menu | Right-click, Menu or Shift+F10 |

Use **Find** for search and replacement. The editor keeps a separate
selection for each tab. A right-click inside a selection keeps it intact.
A right-click outside moves the caret before the menu opens. Right-click
a tab to act on that document without selecting it. Closing other tabs
checks for unsaved changes.

The Open and Save panels operate in the installation's private storage.
In Suzuri, `open notes.txt` opens an external file in the app for its type, and
`open -a Edit notes.txt` opens it in Edit. Edit can only read that file. An external
selection can contain up to 8 MiB of UTF-8 text. Files over 96 KiB open read-only because the
current atomic save operation accepts up to 96 KiB. Its path and siblings
stay with the caller. Save asks for a private destination. Reopening the
same verified object selects the existing tab and preserves pending edits.
Navigate or create folders from Open and Save. These folders stay inside
Edit's private storage and cannot run a project.

In **Open**, click a row or use Up and Down. Hold Shift with either
arrow to extend a range, or press Ctrl+A to select the page. Enter opens
the current row. Right-clicking a selected row preserves the range.
**Open** and **Copy Path** in the menu act on the clicked row. Menu or
Shift+F10 targets the current keyboard row. With the list focused,
Ctrl+C copies all selected paths in listing order for pasting within
Edit. Paths are relative to the private storage root.

With Edit's main window
focused, Super+O requests the protected chooser for an existing file in
`~/documents`. It lists up to 64 visible files with short printable ASCII
names. Escape cancels. An empty or missing directory returns no file.
To export a copy, press Ctrl+Shift+S in the main window, enter a short
printable ASCII filename without a leading dot, then press Super+S.
The desktop asks for approval to create or replace that file in
`~/documents`. The directory must already exist. Enter instead saves
privately. Export takes a snapshot of up to 96 KiB and leaves the current
file binding and unsaved changes intact. If the result is unconfirmed,
check the destination before retrying. Keep kibi for console sessions.

## Session restore

Set both `reopen=on` and `documents=on` in
[`~/.sumi-desktop`](../../docs/desktop.md#preferences) before launching
Edit. At normal logout Edit can remember one clean active file in its
private storage. Reopen checks the installation, session bookmark and
file version again. External selections, unsaved edits, other tabs and
extra views are excluded. This feature provides no crash recovery.

## Closing

Closing a tab, closing the window, quitting or logging out prompts for
each affected unsaved document. **Save** asks for a private filename for
untitled and externally selected files. **Discard** takes effect only
after the whole close succeeds. **Cancel** or a failed publication keeps
all tabs open, including earlier discards. Files already saved stay saved.
While logout awaits other applications, editing pauses. A cancelled
logout makes the buffers editable again.
