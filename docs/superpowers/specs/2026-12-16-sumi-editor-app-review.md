# A Rust application for Sumi · API review draft

16 December 2026 · Phase 9.11 · Reference application · Sumi Edit

Use the editor to test the experience of writing a normal graphical
program. Build it as an ordinary Rust std crate with a Cargo.toml and
src/main.rs. Keep source, Cargo metadata and build output separate from
the directory the user installs.

## Agreed API direction

- Use native Rust builders and composition with reactive state and bindings.
  Support standard controls, custom styling and fully custom drawing.
- Provide lifecycle defaults with optional delegates. Make document support
  a public framework shared by ordinary apps.
- Define commands once. Menus, shortcuts and authorised automation invoke
  the same action. External callers still require independent permission.
- Rust is the primary API. Support C at the lower level. Plan Cargo
  integration through `cargo sumi` for creation, running and packaging.

## Approved naming and separation

The [console design](2026-12-07-sumi-consoles-design.md) names the
windowing system Kami. The [naming guide](../../names.md) calls the
server process `windowd`. These names serve different audiences.

Use **Kami UI** for declarative views, layout, controls, bindings and
visual command presentation. Keep application identity, bundle loading,
document services, command authorisation and tooling under **Sumi**.
A document may be saved without a window. A Save button belongs to Kami UI.
Use `kami::prelude::*` for the graphical API and `sumi` for platform
services. Keep implementation crate names internal. The names and layout below illustrate the packaging proposal.

## What ships

The [bundle contract](2026-12-14-sumi-phase9_1-graphical-api-design.md#41-sumi-app-bundle)
already treats the app as one item with inspectable contents. Keep the
flat Sumi layout. The manifest plays the role of Apple's Info.plist.
Files can offer Show Contents and Fude can inspect the same directory.

    Edit.app/
        app.toml
        bin/edit
        icon.svg
        lib/                 optional private shared libraries
        resources/           translations and syntax definitions

Example app.toml using the [current schema](../../../user-std/sumi-bundle/src/lib.rs).
The identifier and icon are illustrative. Start with one process per
session and allow several documents and windows in it.

```toml
[application]
id = "org.sumi.edit"
name = "Sumi Edit"
version = "1.0"
executable = "bin/edit"
icon = "icon.svg"

[lifecycle]
single_instance = true
background = false

[files]
accepts = ["text/plain"]
```

Copy into ~/applications to install. Removing the bundle leaves documents
and preferences intact. The broker verifies each launch, including the
actual private and system dependencies of dynamically linked apps. Reject
incomplete copies and changed or unverified dependencies. An app ID names
an app but does not authenticate it. Test a second unrelated bundle with
the same ID. It must not inherit permissions.

## What a developer writes

**Decided direction.** Rust with std and a SwiftUI-style declarative view
tree. One editor for text and projects replaces Notes. Use the same
public API for this editor and third-party apps.

**Proposed syntax only.** This sketch shows a document view. The names
and binding syntax are open for review. It does not compile on this base.

```rust
use kami::prelude::*;
use sumi::documents::TextDocument;

fn editor(doc: TextDocument) -> impl View {
    column((
        text_editor(doc.text()).fill(),
        row((label(doc.position()), spacer(), label(doc.encoding()))),
    ))
}

fn main() -> kami::Result<()> {
    DocumentApp::new(editor).run()
}
```

The document owns its buffer. The editor receives a binding, and the
status labels observe cursor position and encoding. Rebuilding the view
description must preserve focus, selection, scroll and undo for the same
document. Give tabs stable document identities independent of position.
Test reordering tabs while editing, switching files and closing a dirty
tab. Render visible text through one editor control. The current
[sumi-ui](../../../user-std/sumi-ui/src/lib.rs) tree has a 256-node limit,
so allocating a widget per line would fail for ordinary files.

Keep [lifecycle delegates](2026-12-14-sumi-phase9_1a-application-lifecycle-design.md#11-equivalent-developer-entry-points)
available for custom behaviour. Let DocumentApp supply routine defaults.
The runtime owns the main loop, window lifetimes and broker connection.
The app owns document state. Keep launch initialisation separate
from creating a document. On a cold file open, deliver the authorised
document directly, without opening a second blank window. An ordinary
launch with no document or restore request creates one untitled document.
Reopening an active editor should focus its last window. File → New
explicitly creates another document.

| Event | Proposed responsibility |
| --- | --- |
| Open document | Supply a scoped document handle and display name. Deduplicate by verified identity and focus an existing view. |
| Save or Save As | Save through the document provider. Obtain a destination from the picker when required. Preserve edits on conflict or failure. |
| Close window | Ask about affected dirty buffers. Defer the response while saving, then complete the request once. |
| Quit or logout | Coordinate one decision across windows. Cancellation keeps documents editable. Discard stale replies after a cancelled attempt. |
| Open folder | Obtain access to the selected tree separately. Never execute commands on folder open. |
| Build | Run a user-selected tool with explicit project access. Keep the UI responsive, allow cancellation and link diagnostics to source. |

## Gap to close before using this as the reference

- [sumi-app](../../../user-std/sumi-app/src/lib.rs) has Delegate<E>,
  Dispatcher<E>, notifications, votes and tokens. Its did_open takes a
  window ID. It needs a distinct document-open contract. Keep both
  event polling and delegates on the same dispatcher.
- [Suzuri](../../../user-std/suzuri/src/client.rs) handles platform details
  itself. Put ordinary startup and window plumbing in the shared runtime.
  Test the document example above first, including startup failure, and then
  test the editor without importing appd or acquiring terminal privileges.
- [Bundle code](../../../user-std/sumi-bundle/src/code.rs) describes code
  sets. The [desktop driver](../../../user-std/appd/src/driver/desktop.rs)
  still calls launch_static. Exercise both static and dynamic launch in A.
- Decide how the public document API exposes save, conflict checks and
  asynchronous cancellation before moving these features out of 10.7.
  Decide whether builds initially use an explicit Suzuri handoff or a
  scoped task API with captured output. A full embedded terminal can wait.

## First editor slice

[Explore file, folder and project views](2026-12-06-desktop-mockups/18-editor.html).
Opening a text file gives a writing surface, find, undo and save.
Opening a folder adds a tree and document tabs. Code can enable line
numbers and highlighting independently. A folder containing a project file
stays in browsing mode until the user explicitly opens that file.
Opening it exposes build commands. Build output appears on request.
Closing the project leaves the folder available. The mockup uses
greetings.project as an illustration. Defer the extension, schema, targets,
script format and execution permissions to a separate design. Opening a
project never runs scripts. The preview only simulates build output.
Keep language servers, debugger, indexing and plugins out of the first
slice. Measure cold launch, idle memory, typing latency and build-time
responsiveness. Keep kibi as the console editor.

The editor itself is Rust. The example project uses C because the existing
[desktop test](../../../xtask/src/desktop/login/reopen.rs) exercises TCC
inside Sumi. The long-term goal is to write, compile, run, package
and distribute a Rust .app entirely on Sumi. Track native Rust tooling
separately from the first editor release.
