# Sumi Edit

Sumi Edit is the Rust reference application for Kami UI. Start with
[the app and declarative views](src/main.rs), [the document and tab
commands](src/workspace.rs) and [the bundle manifest](app.toml).
It uses a single window with multiple tabs. Project execution is disabled.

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
A right-click outside moves the caret before the menu opens.

The Open and Save panels operate in the installation's private storage.
In Suzuri, `app open Edit notes.txt` opens one external file. An external
selection can contain up to 8 MiB of UTF-8 text. Files over 96 KiB open read-only because the
current atomic save operation accepts up to 96 KiB. Its path and siblings
stay with the caller. Save asks for a private destination. Reopening the
same verified object selects the existing tab and preserves pending edits.
The system picker, folder browsing and separate editor windows remain
open work. Keep kibi available for console sessions.
