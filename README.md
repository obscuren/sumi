<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/superpowers/specs/2026-12-06-desktop-mockups/logo/sumi-logo-light.svg">
    <img src="docs/superpowers/specs/2026-12-06-desktop-mockups/logo/sumi-logo.svg" width="104" height="104" alt="Sumi logo">
  </picture>
</p>

<h1 align="center">Sumi</h1>

<p align="center"><strong>An open-source operating system built to make computers personal again.</strong></p>

![Sumi’s drawing gallery displaying type, colours and a mountain landscape](docs/screenshots/drawing-gallery.png)

*The drawing gallery running in Sumi on an emulated ARM machine.*

## Why I started Sumi

I want to be able to open my computer ten years from now, find something
I made today, and pick up where I left off. Even if the company that made
the computer is gone. Even if a service I used along the way has shut down.

That’s part of what I mean by *personal*. The things I make on my computer
should be mine to keep. I should get to decide what it remembers, what it
shares, and when it leaves me alone.

I also want to feel free to experiment. I want to take a piece of work in
a completely different direction, spend an afternoon on it, and still be
able to go back and rescue one good idea from the morning’s version.

That’s why I started Sumi. I wanted to see how far we could take those
ideas if we got to make the decisions all the way from the kernel to the
desktop.

## What that looks like

**Room to change your mind.** Sumi’s filesystem, [Kura](docs/kura.md),
lets you browse saved versions of a file or folder. You can copy an earlier
draft out of a snapshot and put it next to the one you’re working on.
You get to keep both.

**Help when you ask for it.** Imagine coming back to a half-finished
project and asking, “Where was I?” Your computer could show you the files
you’d been working on, explain what changed, and open the version you
remember. You could check its sources, carry on asking questions, or
tuck the conversation away and get back to work.

That’s the idea behind [Kokoro](docs/superpowers/specs/2026-12-16-sumi-local-intelligence-vision.md),
the working name for Sumi’s planned local assistant. It should work
offline, with access only to what you choose to share. You should be able
to use the entire desktop without ever installing a model.

**The freedom to make it yours.** If you’ve ever wondered how your
computer works, I want you to be able to follow a question as far as
your curiosity takes you. And if you find something you’d do differently,
you should be free to change it and share your version with someone else.
That’s why Sumi is open source.

## Where Sumi is today

Sumi is an operating system written in Rust, in active development.
You can boot it in QEMU on x86-64 and AArch64, sign in to a graphical
desktop, open a terminal, and explore Kura. Use a disposable disk while
you experiment. The on-disk format is still changing.

### Screenshots

These screenshots come from the AArch64 desktop walkthroughs in QEMU
using test accounts and sample applications.

| Graphical login | Suzuri terminal |
| --- | --- |
| [![Sumi login screen](docs/screenshots/login.png)](docs/screenshots/login.png) | [![A Fude shell in Suzuri](docs/screenshots/terminal.png)](docs/screenshots/terminal.png) |
| **Switching windows** | **Launching a program** |
| [![Window switcher over the Colour study app](docs/screenshots/switcher.png)](docs/screenshots/switcher.png) | [![Programs launcher with sample applications](docs/screenshots/programs.png)](docs/screenshots/programs.png) |

The [full Sumi roadmap](docs/superpowers/specs/2026-12-06-os-design.md#7-roadmap-phases-each-ends-in-something-visible)
tracks all 16 phases from boot to physical hardware. The
[KuraFS, desktop and applications checklist](docs/superpowers/plans/2026-12-15-sumi-kura-desktop-roadmap.md)
covers the current milestones in detail.

## Design mockups

**[Try the interactive mockups in your browser](https://obscuren.github.io/sumi/)**

Open [Kokoro](https://obscuren.github.io/sumi/21-kokoro-desktop.html#chat)
to explore a Rust build error. Drag the desktop edge, pop out the conversation,
or [draw your own assistant seal](https://obscuren.github.io/sumi/22-kokoro-settings.html).
You can also [try Sumi Edit](https://obscuren.github.io/sumi/18-editor.html#project).

These are design studies. Replies and builds are simulated. Select a preview
below to see the full-size image.

| Browsing earlier versions in Files | Asking Kokoro about a build error |
| --- | --- |
| [![Files showing saved versions of a document][versions]][versions] | [![Kokoro above the editor and terminal][assistant]][assistant] |
| **Moving the conversation into its own window** | **Drawing a personal seal in Settings** |
| [![A detached conversation with a proposed Rust edit][floating]][floating] | [![Assistant settings with a hand-drawn cat seal and live preview][settings]][settings] |

[versions]: docs/superpowers/specs/2026-12-06-desktop-mockups/png/16-files-versions.png
[assistant]: docs/superpowers/specs/2026-12-06-desktop-mockups/png/21-kokoro-code.png
[floating]: docs/superpowers/specs/2026-12-06-desktop-mockups/png/21-kokoro-personal-popout.png
[settings]: docs/superpowers/specs/2026-12-06-desktop-mockups/png/22-kokoro-personal.png

To explore offline, open the [mockup gallery](docs/superpowers/specs/2026-12-06-desktop-mockups/index.html)
from a local checkout.

## Try Sumi

From the repository root, run `cargo xtask doctor` to check your build
tools and QEMU installation. Follow the [desktop guide](docs/desktop.md)
to set up a local test account, then start a disposable x86_64 session.
For a persistent guest on either architecture, follow the guide’s
[first startup instructions](docs/desktop.md#start-a-session).

```sh
cargo xtask --arch x86_64 desktop --login
```

See the [ARM guide](docs/arm64.md) for firmware and acceleration on
AArch64. If you’re curious about the internals, [Sumi’s invariants](docs/invariants.md)
explain the rules the system depends on, where the code enforces them,
and how they’re tested.

## Get involved

One way to help is to try something you’d normally do on your own
computer. Tell us what you tried, where you got stuck, and what you
wished had happened instead. That’s especially useful while we can
still change how the pieces fit together.

Sumi is released under the [MIT License](LICENSE).
