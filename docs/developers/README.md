# Sumi Developer Library

Build a native Rust application with Kami, or learn how to design a reusable Sumi
framework. The application walkthrough uses the Cargo plugin in this checkout.
The [framework guides](frameworks/README.md) cover the first framework, `sumi-ai`, and the
proposed Asobi pilot.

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
A title has [at most 128 bytes](kami/long-windows.md#limits-that-remain).
The host check catches type errors. Seeing the pixels and testing input requires a guest.

When the [desktop prerequisites](../desktop.md) are ready, run `cargo sumi run` from
Sketch to open it in a disposable guest. Close the window to end the run.
Only build projects you trust. Build scripts execute on your host.

## Choose a next step

| Goal | Start here |
| --- | --- |
| Add controls, commands or clipboard support | [Building a desktop application](../desktop.md#build-a-rust-application-from-the-host) |
| Say what is in a window, for an assistant or a screen reader | [Describe your window](kami/describing-your-window.md) |
| Ask what is in other windows, in a program that may | [Ask what is in other windows](kami/reading-windows.md) |
| Handle clicks and keys, or ask before something is lost | [What a click or a key is for](kami/clicks-and-keys.md) |
| Show rows with columns, sort them and select several | [Show rows in a table](kami/table.md) |
| Show thousands of elements, or let something scroll | [Scroll, and show thousands of elements](kami/long-windows.md) |
| Let people select and copy a text | [Let people select and copy text](kami/text-and-fields.md) |
| Show a long text in lines | [Show a long text](kami/long-windows.md#show-a-long-text) |
| Do slow work while the window goes on | [Do slow work without stopping your window](kami/background-work.md) |
| Follow a real editor from its views to document commands | [Sumi Edit](../../apps/Edit/README.md) |
| Understand which paths a program can see | [Sumi's file hierarchy](../hierarchy.md) |
| Package an app | Inspect `app.toml`, choose a unique application ID and follow the [bundle instructions](../desktop.md#build-a-rust-application-from-the-host). |
| Open files in your app or define a file type | [Open files in your app](applications/file-types.md) |
| Share a development API across applications | [Frameworks](frameworks/README.md) |
| Connect, listen or look up a host name | [Use the network with std::net](networking/std-net.md) |
| Ask a language model, in a program of this repository | [Use `sumi-ai`](assistant/using-sumi-ai.md) |
| Make a secure connection, as for `https` | [Connect over TLS](networking/std-net.md#connect-over-tls) |

If Cargo cannot find `sumi`, check that the checkout's `target/debug` is on
`PATH` in the same shell. If Sketch already exists, choose another name or a fresh
parent. The generator creates a new directory and leaves existing projects alone.

## Read the date and measure time

`SystemTime::now()` gives the date. It asks the kernel each time, so it needs no
path and no permission and works in a program with an empty view.

```rust
use std::time::{Instant, SystemTime, UNIX_EPOCH};

fn main() {
    let start = Instant::now();
    let date = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    println!("{} seconds since 1970", date.as_secs());
    println!("took {:?}", start.elapsed());
}
```

- Use `Instant` for timeouts and for measuring. The date can be set while your
  program runs, so it can jump forward or back. `Instant` cannot.
- `SystemTime::now()` never waits or fails. On a machine without a working clock
  it gives 1970 plus the time since boot. If a date matters to you, for example to
  keep a deadline, treat a year before 2026 as "no date". For certificates
  [`sumi-tls`](networking/std-net.md#connect-over-tls) does this for you.
- In C, `clock_gettime` with `CLOCK_REALTIME` gives the date and
  `CLOCK_MONOTONIC` the time to measure with. They behave the same way.
- No program can set the clock but the service `clockd`, not even one that runs
  as root.
- A program in this repository that starts with the system can run before the
  date is set. It waits with `sumi_rt::wall_clock_wait`.

Host tests cover this. In test boots of 23 December 2026, on x86 and aarch64,
programs read the right date, also in a view of `/tmp` alone. No boot has a missing
clock, or a date that changes. [Rule X11](../invariants.md#9-hardware) has the exact terms.

## File recovery

[Recover a saved file from a script](kurafs/file-recovery.md).

## Independent recovery

[Check a pool from the recovery shell](kurafs/independent-recovery.md).

## Space and storage alerts

[Check storage before retrying a save](kurafs/space-and-alerts.md).

## Networking

1. [Use the network with std::net](networking/std-net.md). Start here: TCP, UDP
   and names with Rust's standard library, and TLS over it.
2. [Use the internal sumi-net crate](networking/sockets.md) for what `std::net`
   cannot do, in a program in this repository.
3. [Look up a host name with its TTL](networking/resolving-names.md), with the
   same crate.

## Language models

[Ask a model from a program with `sumi-ai`](assistant/using-sumi-ai.md). An app opened from
the desktop cannot do this yet.

## Design a framework

Use the proposed Asobi pilot to work through these decisions. Its crate
and examples are still pending. For a framework that is built, read
[`sumi-ai`](../../frameworks/ai/README.md) and its admission checklist.

1. [Walk through Asobi](frameworks/asobi.md) from a game author's perspective.
2. [Choose a framework boundary](frameworks/architecture.md) and trace its dependencies.
3. [Plan the package](frameworks/creating-frameworks.md) (draft).
4. [Apply the API conventions](frameworks/conventions.md) (draft).
5. [Assess compatibility](frameworks/compatibility.md) before changing an interface.
6. [Plan tests](frameworks/testing.md) for standalone and embedded scenes.
