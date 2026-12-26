---
title: Open files in your app
description: Say which files your app opens, define a file type of your own, and read the file you are given.
audience: developers
subsystem: applications
topic: file-types
status: current
verified_at: "72c06d98600b8e70e88f9f47e1fe89d4dc8943d1"
order: 10
sources:
  - user-std/sumi-bundle/src/lib.rs
  - user-std/sumi-bundle/src/types.rs
  - user-std/sumi-bundle/src/types/tests.rs
  - user-std/sumi-bundle/src/code.rs
  - user-std/appd/data/types.toml
  - user-std/appd/src/open.rs
  - user-std/appd/src/open/tests/
  - user-std/appd/src/opening.rs
  - user-std/kami/src/runtime.rs
  - user-std/sumi/src/document.rs
  - user-std/sumi/src/document/selected.rs
  - user-std/appd/src/driver/actions.rs
  - crates/sumi-proto/src/app/action.rs
  - xtask/src/sdk.rs
  - xtask/src/sdk/acceptance/open.rs
  - xtask/src/sdk/fixtures/text.rs
  - xtask/src/sdk/fixtures/peek.rs
---

# Open files in your app

When somebody types `open plan.notebook`, Sumi looks for an app that opens that
type of file. This page adds that to a Kami app in two steps: say what you open
in `app.toml`, and read the file in your code.

You need a project made with `cargo sumi new`. The example is called Notebook.
See [Open your first project](../README.md#open-your-first-project) for the tools.

## Say what your app opens

Add this to `app.toml`:

```toml
[files]
accepts = ["text/plain", "application/x-notebook"]

[types."application/x-notebook"]
name = "Notebook page"
extensions = ["notebook"]
kind_of = "text/plain"
```

`accepts` lists the types that your app opens, at most 64. A type is written as a
MIME type in lower case. An app without `accepts` is never given a file.

If you accept a type, you also get the types that are a kind of it. An app that
accepts `text/plain` is therefore offered Rust source too. An app that accepts
only `text/x-rust` is not offered plain text.

The types that Sumi knows are in `/sys/share/types.toml`. You can accept them
without defining them.

## Define a type of your own

Do this only for a type that Sumi does not know.

| Key | Meaning |
| --- | --- |
| `name` | What people see. Required. |
| `extensions` | Up to 16 endings of a file name, without the first dot. Each has 1 to 32 lower-case letters, digits or `.` `+` `-` `_`, and does not start or end with a full stop. Capitals in a file name do not matter. |
| `kind_of` | One more general type. Leave it out if there is none. |

Defining a type does not mean that your app opens it. Put it in `accepts` too, or
accept the type that it is a kind of.

**You cannot change what Sumi already knows.** If you define a type from
`/sys/share/types.toml`, your definition is ignored. If you claim an extension
from there, such as `txt`, or a longer one that ends in it, such as `notes.txt`,
the claim is ignored. Your app still works, and nothing warns you. Check the
table first:

```sh
grep notebook /sys/share/types.toml
```

If this prints nothing, the name is free there.

**Another app may define the same type or extension.** Neither app wins by being
installed first, and neither changes what the other says. The apps that fit are
offered together, and the user picks one. An app that opens exactly the type
comes before one that opens a more general type. Use a long and unusual extension
to avoid this.

A new app never takes files away from an app that the user chose before.

## Read the file

Replace `src/main.rs`:

```rust
use kami::prelude::*;
use sumi::document::{
    Document, Error,
    selected::{File, Files, Selected},
};

fn read(selected: Selected) -> sumi::document::Result<String> {
    let file = Document::open(&mut Files::default(), File::Selected(selected))?;
    let text = std::str::from_utf8(file.version().bytes()).map_err(|_| Error::Invalid)?;
    Ok(format!("{}\n\n{text}", file.name()))
}

fn main() -> kami::Result<()> {
    let shown = State::new(String::from("No file yet"));
    let view = shown.clone();
    App::new("Notebook")
        .on_document(move |selected| {
            shown.set(read(selected)?);
            Ok(())
        })
        .window("Notebook", move |_| Text::new(view.get()).padding(24))
        .run()
}

#[test]
fn shows_the_name_and_the_text() {
    let file = std::fs::File::open("app.toml").unwrap();
    let text = read(Selected::read(file, "app.toml").unwrap()).unwrap();
    assert!(text.starts_with("app.toml\n\n[application]"));
}
```

Check it on your computer, in the project's directory:

```sh
cargo test --offline
```

Look for `test shows_the_name_and_the_text ... ok`. This checks the code that
reads the file. To see `open` give your app a file, the app has to be installed
in a Sumi guest.

What to expect in `on_document`:

- It gets one file at a time, on the thread that draws. If the file starts your
  app, it runs before the window is drawn for the first time.
- If your app runs already, the running copy gets the file. An app with
  `single_instance = false` under `[lifecycle]` gets a new copy for each file.
- `Selected` holds what was in the file at that moment, up to 8 MiB. A larger
  file is refused.
- The name is only for showing. You get no path and no access to other files in
  the folder.
- **You cannot write to the file.** Save to the app's private storage instead, or
  offer the user a copy with `App::on_export`, or [with a button](../kami/clicks-and-keys.md#let-a-button-save-a-file).
- Return an error if you cannot use the file. `open` then says that your app
  could not open it. If the file had started your app, the app ends.
- Be quick. The desktop ends an app that does not answer within 8 seconds. Do slow
  work after you return.

A file with an unknown type can reach any app that accepts something, if the user
names that app. So always check the contents.

## Names and files that Sumi checks

- **Actions.** Every app has the actions `quit` and `activate`. If your
  `app.toml` declares an action with one of these names, the file is invalid and
  the app does not start.
- **Icon.** If `app.toml` names an icon, the app does not start while that file
  is missing. Kokoro does not list it then, and the launcher shows `Check code, libraries and icon`. An app
  without `icon` starts without one.
- **Everything else in `app.toml`.** An unknown key, or a type or extension
  written in a way that is not allowed, also makes the file invalid. Kokoro
  does not list the app then, and the launcher shows `Check app.toml`.

To let people control your app with `tell`, see
[Register commands and actions](../../desktop.md#register-commands-and-actions).
Give an action `caller = "user"` to show it there. An action with
`caller = "private"`, or without `caller`, is not shown.

## Evidence and limits of this page

**The example** was built as a new project on a Mac on 25 December 2026, and its
test passed. The `app.toml` lines above were read with Sumi's own code there, which
gave `plan.notebook` the new type. Notebook itself has not run on Sumi.

**On the host.** The rules for types and extensions and the two reserved actions
are checked in `user-std/sumi-bundle/src/types/tests.rs`, among others by
`a_manifest_refuses_bad_types_and_reserved_actions`,
`an_app_cannot_take_a_system_type_or_extension` and
`every_app_for_one_extension_answers`. Which app gets a file is checked in
`user-std/appd/src/open/tests.rs`, among others by
`the_nearest_app_wins_without_a_choice`. That a new app takes no files from an app
that the user chose is checked by `installing_never_overrides_a_choice` in
`user-std/appd/src/open/tests/installing.rs`.

**In a guest.** `cargo xtask open-check` passed on 25 December 2026, on x86 and
aarch64. It uses two test apps:

- [`text.rs`](../../../xtask/src/sdk/fixtures/text.rs) is a Kami app that accepts
  plain text. A file of Rust source started it, and it got the file again while it
  ran.
- [`peek.rs`](../../../xtask/src/sdk/fixtures/peek.rs) does not use Kami. It defines
  a type of its own and got a file with that extension. It could not open the
  file's folder or a file beside it, and could not change the file.

What `open` and the launcher do when the icon is missing was tried by hand on
aarch64 on 24 December 2026.

**Not tried in a guest,** among other things: two apps that define the same
extension, a claim on an extension that Sumi knows already, a file larger than
8 MiB, several files for an app with `single_instance = false`, an app that returns
an error from `on_document`, and an app that takes longer than 8 seconds with a file.
