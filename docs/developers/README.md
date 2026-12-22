# Sumi Developer Library

Build a native Rust application with Kami, or learn how to design a reusable Sumi
framework. The application walkthrough uses the Cargo plugin in this checkout.
The [framework guides](frameworks/README.md) cover the proposed Asobi pilot.

## Open your first project

Start at the repository root on a host with Sumi's [development prerequisites](../../README.md).
The following commands build the Cargo plugin, create a temporary project named
Sketch and check its Rust code on the host. They assume the pinned toolchain and
dependencies are already installed. On a first build with registry access, omit
`--offline` to let Cargo fetch missing packages.

```sh
cargo build --locked --offline -p xtask --bin cargo-sumi
export PATH="$PWD/target/debug:$PATH"
project=$(mktemp -d)
cd "$project"
cargo sumi new Sketch
cd Sketch
cat src/main.rs
cargo check --offline
```

Look for `Created Sketch` and a successful Cargo check. Run `pwd` to see where
the project lives. For a permanent project, choose a directory you keep instead
of the temporary parent. The generated manifest uses local paths to this checkout.
Moving the checkout requires updating those paths.

## Read the window

The [Kami example](../../user-std/kami/examples/hello.rs) supplies the generated
program. The plugin substitutes your project name for the application and window titles.

```rust
use kami::prelude::*;

fn main() -> kami::Result<()> {
    App::new("Sketch")
        .window("Sketch", |_| Text::new("Welcome to Sumi").padding(24))
        .run()
}
```

The closure passed to `window` builds the view. Change the message in `Text::new`
and check again. Changing the first argument of `window` changes the title instead.
The host check catches type errors. Seeing the pixels and testing input requires a guest.

When the [desktop prerequisites](../desktop.md) are ready, run `cargo sumi run` from
Sketch to open it in a disposable guest. Close the window to end the run.
Only build projects you trust. Build scripts execute on your host.

## Choose a next step

| Goal | Start here |
| --- | --- |
| Add controls, commands or clipboard support | [Building a desktop application](../desktop.md#build-a-rust-application-from-the-host) |
| Follow a real editor from its views to document commands | [Sumi Edit](../../apps/Edit/README.md) |
| Understand which paths a program can see | [Sumi's file hierarchy](../hierarchy.md) |
| Package an app | Inspect `app.toml`, choose a unique application ID and follow the [bundle instructions](../desktop.md#build-a-rust-application-from-the-host). |
| Share a development API across applications | [Frameworks](frameworks/README.md) |
| Connect, listen or look up a host name | [Use the network with std::net](networking/std-net.md) |

If Cargo cannot find `sumi`, check that the checkout's `target/debug` is on
`PATH` in the same shell. If Sketch already exists, choose another name or a fresh
parent. The generator creates a new directory and leaves existing projects alone.

## File recovery

[Recover a saved file from a script](kurafs/file-recovery.md).

## Independent recovery

[Check a pool from the recovery shell](kurafs/independent-recovery.md).

## Space and storage alerts

[Check storage before retrying a save](kurafs/space-and-alerts.md).

## Networking

1. [Use the network with std::net](networking/std-net.md). Start here: TCP, UDP
   and names with Rust's standard library.
2. [Use the internal sumi-net crate](networking/sockets.md) for what `std::net`
   cannot do, in a program in this repository.
3. [Look up a host name with its TTL](networking/resolving-names.md), with the
   same crate.

## Design a framework

Use the proposed Asobi pilot to work through these decisions. Its crate
and examples are still pending.

1. [Walk through Asobi](frameworks/asobi.md) from a game author's perspective.
2. [Choose a framework boundary](frameworks/architecture.md) and trace its dependencies.
3. [Plan the package](frameworks/creating-frameworks.md) (draft).
4. [Apply the API conventions](frameworks/conventions.md) (draft).
5. [Assess compatibility](frameworks/compatibility.md) before changing an interface.
6. [Plan tests](frameworks/testing.md) for standalone and embedded scenes.
