# Desktop and window management

A person who logs in on the desktop gets a session of their own. Its broker is **`appd`**. It starts the
programs, keeps the rights of each, and stands between them: a program never talks to another one
directly, but asks `appd`. `windowd` draws the windows and knows which of them is in front, and `logind`
starts and locks the session.

Most of what there is to know about the desktop is in [the guide to the desktop](../../desktop.md) and
in the [invariants](../../invariants.md). The pages here are about what one program may learn of
another. For now that is one page.

## Reading paths

Start with the page for your role.

<!-- sumi:topics:start -->

- internals · [How one program reads the window of another](../../internals/desktop/reading-a-window.md) (current)

<!-- sumi:topics:end -->

## Contracts and evidence

[Invariant D7u](../../invariants.md) says who may read a window, D7m who gets a list of the windows, D7j
what a sealed app is, and D7h what a window tells.

Decisions are in the [assistant design](../../superpowers/specs/2026-12-23-assistant-design.md), section 4,
and in the [plan of round 2](../../superpowers/plans/2026-12-23-assistant-round2-elements.md).

The host tests are in `user-std/appd/src/reads/tests.rs`. In a guest `cargo xtask kokoro-check` has Kokoro
read the terminal's window.
