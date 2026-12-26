# Kami, the UI framework

Kami is what a Rust app on Sumi builds its window with. The app says what the window should
show. Kami measures it, lays it out, draws it, and handles the keys and the pointer. In
[Sumi names](../../names.md) it is called Kami UI, because Kami alone also names the
windowing system.

Three crates share the work:

- **`kami`** is what an app imports. It has the views, such as `Column`, `Button` and
  `Scroll`, the state they show, commands, menus, and the app's loop.
- **`sumi-ui`** holds the elements of one window as a tree. It does the layout, the drawing,
  the focus, scroll bars and dividers, and collects a description. Kami builds the tree from
  the views.
- **`sumi-exchange`** has the format of a description, its limits, and the text that a
  reader gets. An app reaches it as `kami::semantics`.

These pages cover three parts:

- **Large windows.** There is no limit on the number of elements any more. Kami measures
  only what is new, and an area can scroll. A long text wraps to the width of its place, and only the
  lines in view are drawn.
- **Rows and clicks.** A list or a table keeps its place while its rows change, and a click is for
  the row that was on the screen. Quick clicks and keys do the same as slow ones, but for some
  letters while a field opens. What is typed after a copy, a cut or a paste
  comes after it. While a `Dialog` is open, nothing behind it can be used.
- **Descriptions.** A window can say what is in it, what is selected and what the app can
  do. It is meant for an assistant or a screen reader. The elements do most of it without
  help from the app.

**Who reads a description.** Kokoro, the assistant, is the only program that [may read another
one's window](../../developers/kami/reading-windows.md), and it came into the desktop's
image on 25 December 2026. In a guest it has asked the terminal and one Kami app, whose answer
the check does not look at. The answers of Kami apps are tested on the host.

**Not there yet.** Popup menus are not described. A page about a first window is still to come.
Until then, start with the [Developer
Library](../../developers/README.md#open-your-first-project).

## Reading paths

Start with the page for your role.

<!-- sumi:topics:start -->

- developers · [Describe your window to an assistant or a screen reader](../../developers/kami/describing-your-window.md) (current)
- developers · [Ask what is in other windows](../../developers/kami/reading-windows.md) (current)
- developers · [What a click or a key is for](../../developers/kami/clicks-and-keys.md) (current)
- developers · [Let people select and copy text](../../developers/kami/text-and-fields.md) (current)
- developers · [Show rows in a table](../../developers/kami/table.md) (current)
- developers · [Scroll, and show thousands of elements](../../developers/kami/long-windows.md) (current)
- developers · [Do slow work without stopping your window](../../developers/kami/background-work.md) (current)
- internals · [Layout and measuring: only what changed](../../internals/kami/layout-and-measuring.md) (current)
- internals · [Rows: which are read, which stay, and which one a click is for](../../internals/kami/rows-and-clicks.md) (current)
- internals · [How a window describes itself](../../internals/kami/describing-windows.md) (current)
- internals · [The sheet: a program at the top of the desktop](../../internals/kami/sheet.md) (current)
- engineering · [Use each element of Kami in a guest](../../engineering/kami/element-checks.md) (current)
- reference · [Limits of a window description](../../reference/kami/description-limits.md) (current)
- reference · [The text of a window description](../../reference/kami/description-text.md) (current)

<!-- sumi:topics:end -->

## Contracts and evidence

[Invariant D7h](../../invariants.md) says what an editor or a window may tell another program, D7l
which row a click is for, D7m who gets a list of the windows, D7u who may read one, D7n what a window
does without memory, D7p what an open dialog holds back, D7q that a field does not change a text that it
cannot show whole, D7r that what is selected in a table is there, and D7s that what is typed after a copy
or a paste comes after it. The limits are constants in `user-std/sumi-exchange/src/semantics.rs` and
`semantics/parts.rs`.

Decisions are in the [design of Kami's
elements](../../superpowers/specs/2026-12-23-kami-elements-design.md) and in the [plan of
round 2](../../superpowers/plans/2026-12-23-assistant-round2-elements.md), milestones A and
B. The [assistant design](../../superpowers/specs/2026-12-23-assistant-design.md) says what
the descriptions are for.

The host tests are in `user-std/kami/tests/views.rs` and `tables.rs`,
`user-std/kami/src/describe/tests.rs`, `user-std/sumi-ui/src/tests.rs`, and beside the format in
`user-std/sumi-exchange/src/semantics/`. Those for a text that wraps are in
`user-std/sumi-ui/src/tests/flow.rs`, `user-std/sumi-ui/src/semantics/tests/flow.rs` and
`user-std/sumi-gfx/src/text/tests.rs`, those for how elements look in
`user-std/sumi-ui/src/tests/looks.rs`, and those for what an app answers in
`user-std/kami/src/runtime/describing/tests.rs`. Those for rows and clicks are in
`user-std/sumi-ui/src/tests/pictures.rs`, `user-std/sumi-ui/src/tests/table.rs`,
`user-std/kami/src/runtime/pointer_input.rs` and `user-std/kami/src/runtime/batches.rs`, and those
for tables and dialogs in `tables.rs` and `dialogs.rs` of `user-std/kami/src/runtime/batches/`.
That a refused picture does not end a window is tested in `user-std/kami/src/runtime/draw.rs`,
and what waits for the clipboard in `user-std/kami/src/runtime/clipboard/tests.rs`. In a guest,
[`elements-check`](../../engineering/kami/element-checks.md) uses each element with keys and with
the mouse.
