# Phase 9.11 · Kami UI and the Sumi desktop

16 December 2026 · Design for review · Base `ca0aeabc`

[Implementation plan](../plans/2026-12-16-sumi-phase9-11-desktop-plan.md) ·
[Bundle and editor sketches](2026-12-16-sumi-editor-app-review.md) ·
[Interactive study](2026-12-06-desktop-mockups/18-editor.html)

## 1. What must work

A Rust developer builds a std application outside the OS workspace, packages
a directory, copies it into ~/applications and opens it from Fude and the
launcher. A second user can install another copy independently. The app
opens documents, exchanges data, handles commands, survives a cancelled
logout and quits cleanly. It needs no private headers, broker exception,
image recipe, reserved identity or privileged terminal channel. Repeat
with an unrelated developer bundle after assembling the image.

Sumi Edit is the first substantial consumer. A small independent program
guards against quietly tailoring the API to the editor. Run both alongside
Suzuri with the real greeter, shell and broker.

The [graphical API](2026-12-14-sumi-phase9_1-graphical-api-design.md)
and [lifecycle contract](2026-12-14-sumi-phase9_1a-application-lifecycle-design.md)
govern wire behaviour and lifecycle ordering. This design updates the
[roadmap](../plans/2026-12-15-sumi-kura-desktop-roadmap.md) for an 8 GiB
desktop, dynamic launch from A, Kami UI, and a single editor across 9.11
and 10.7. Public names and this division of responsibility are decided.
Rust signatures, resource limits and implementation sequencing are proposals.

## 2. Public API boundary

| Surface | Owns | Existing starting point |
| --- | --- | --- |
| Sumi, Rust crate `sumi` | Applications, bundle identity, jobs, permissions, typed actions, document access, saves and history | sumi-bundle, sumi-app, sumi-exchange, sumi-recovery, appd |
| Kami, Rust crate `kami` | Graphical application loop, windows, views, focus, layout, menus, theme, input, accessibility and drawing | sumi-window, sumi-ui, sumi-gfx, sumi-glyphs, graphical lifecycle adapter |
| Kami UI | Declarative interface imported with `use kami::prelude::*;` | Retained client-side controls and command routing |
| Desktop services | Authenticated admission and policy in appd, composition and routing in windowd, protected interaction in dispd | Existing service boundaries and public protocols |
| Developer tools | `cargo sumi` creates, runs and packages applications | Reuse target configuration and manifest validation from the workspace |

Kami may depend on Sumi. Sumi must build for a console program without
pulling in a compositor connection or UI toolkit. For example, Sumi owns
saving a document. Kami supplies a Save dialog, menu item and shortcut.
Introduce public crates over existing libraries incrementally. Keep
implementation names private where possible. Retain direct window clients,
the lower-level C API and their existing protocol negotiation. Avoid
requiring Rust object layout across a shared library or IPC boundary.

### Typical Rust application

Illustrative public syntax, to be checked by building the examples in A.

```rust
use kami::prelude::*;

fn main() -> kami::Result<()> {
    App::new("Hello")
        .window("Hello", |_| Text::new("Welcome to Sumi").padding(24))
        .run()
}
```

`App` owns the event loop and standard window behaviour. `DocumentApp`
adds open, new, save, recent documents and close coordination over Sumi
document handles. A developer can supply a delegate for exceptional
decisions. Use one dispatcher for callbacks and event polling. Deliver on
the UI thread without re-entering handlers. Post worker results with
window and document generation checks. Closing a window invalidates its
pending work. Defer a close or termination decision without blocking the
event loop. Resolve each token once and ignore cancelled attempts.

### Declarative views

Use native Rust builders, tuples and modifiers. A view describes the
controls to display from current state. `State<T>` stores local observable
values, `Binding<T>` passes read/write access, and shared models own
document data. Environment values carry locale, theme and accessibility.
Track dependencies while evaluating a view. Coalesce invalidations after
the handler returns, reconcile by stable identity, then lay out changed
subtrees and repaint damaged regions. Drop subscriptions on removal.

Key repeated rows and tabs by stable identity. Keep focus, selection, undo,
composition and scroll position across updates. A reorder must not move
an edit to another document. Virtualise lists and text. The existing
sumi-ui limit of 256 nodes precludes a node per line. Start with stacks,
splits, scrolling, labels, fields, buttons, lists, trees, tabs, menus,
dialogs, text editing, status and custom drawing. Expose standard keyboard
and semantic actions for custom controls. Custom styling and direct
drawing remain available within ordinary window and input constraints.

## 3. Commands and right-click menus

**Context menus are part of Kami UI.** Every standard control with relevant
actions has a default menu. Applications can compose, extend or replace
one on a view. Standard editing commands come from the same registry as
the menu bar, buttons, shortcuts and palette. A local command becomes
externally callable only through a separately declared, authorised action.

```rust
TextEditor::new(document.text())
    .context_menu(|menu| {
        menu.standard_editing()
            .separator()
            .command(Command::Find)
    })
```

The example shows the proposed menu builder. A menu contains commands,
separators, checked or exclusive choices and bounded submenus. Derive
translated labels, shortcut hints, enabled and checked state from the
command target. Suppress empty groups. Expose menu roles, ordering,
state, labels and submenu relationships to accessibility clients.

| Origin | Default behaviour |
| --- | --- |
| Text field or editor | Undo, Redo, Cut, Copy, Paste, Select All and relevant document commands. Keep a selection when invoked inside it. Otherwise place the caret at the hit point. Respect read-only and secret fields. |
| File tree | Address the clicked item. Preserve a multi-selection when clicking within it. Offer Open, Copy Path and applicable actions. A project file offers explicit Open Project. |
| Document tab | Target that tab even when inactive. Offer Save, Close and Close Others with normal dirty-document handling. |
| Window frame and task button | Window manager actions on the named window, including restore, minimise, maximise, move to workspace and close. |
| Launcher and favourites | Pin or unpin the selected installation. Revalidate identity when acting. |
| Tray | Route to the selected icon owner through the tray host. Keep app menus separate from trusted shell actions. |

1. Invoke on secondary click, the Menu key or Shift+F10. Keyboard invocation
   anchors at the selection, caret or focused control. Respect button
   mapping. Do not trigger on a cancelled gesture or completed drag.
2. Snapshot the originating session, window, document, responder and
   selection identity. A popup takes temporary navigation focus. Preserve
   the original responder. Use the lifecycle §6 chain with modal boundaries.
   Unsupported continues lookup, disabled stops, enabled chooses one target.
3. Attach an owned popup in work-area coordinates. Flip or clamp at edges,
   account for scale and the bar, and scroll long lists. Use arrows, Home,
   End, Enter, Escape, mnemonics and type-ahead. Left and Right traverse
   submenu levels. Escape closes one level at a time.
4. Revalidate before execution. Cancel a stale target without retargeting
   the current document. Prevent duplicate execution on release or repeat.
   Consume outside dismissal without activating underlying controls.
   Restore focus when the original target survives. Cancel on parent loss,
   workspace departure, lock, VT change, logout or protected interaction.
5. The current [family model](../../../user-std/windowd/src/family.rs)
   permits one direct child per launch and restricts panel popups. Start
   with one popup and render submenu levels in that surface. Use bounded
   in-window menus in dialogs where a child cannot be allocated. Preserve
   modal input rules. C must account for multiple roots, dialog ownership
   and transient memory before extending reservations. The tray host
   needs an explicit bounded presentation path. Never grant a tray client
   panel authority to obtain a popup.

## 4. Launch, installation and the loader

A Sumi App Bundle is a directory containing app.toml, a relative executable,
optional icon, resources and private lib directory. See the [example
manifest](2026-12-16-sumi-editor-app-review.md#what-ships). Keep build
metadata outside the distributed bundle. Copy into ~/applications for a
user or administer /applications for the system. Removing a bundle removes
its catalogue entry while preserving documents and personal data. No
installer scripts. Fude management and the launcher use the same broker.

Resolve a catalogue choice to an installation record. Distinguish origin,
manifest identity, verified code and installation generation from live
job, session and process identity. Reject ambiguous bare names. Display
origin for duplicates. Recheck at launch even after a fresh scan. Publish
only complete verified installations. Replacement invalidates stale
choices, associations requiring confirmation, and grants lacking continuity.
Watch updates accelerate discovery. On overflow or restart invalidate
uncertain choices and perform a bounded rescan.

A supports both static and dynamically linked programs. Bind the executable,
interpreter and transitive dependencies to the actual verified versions
loaded. Use frozen code handles and a restricted loader view of approved
bundle libraries and sealed system runtime. Include resolution order and
runtime identity in verification. Prevent fallback to mutable paths or
unverified later loads. If the bound view cannot be constructed, refuse
launch. Running instances retain pinned code through replacement.
Keep the static path and direct ELF execution with their own identity rules.

Use one broker route for Fude, launcher and authorised app requests.
Resolve, verify, check policy, select instance, create a restricted job
if needed, deliver intent, await readiness, then report outcome. Coalesce
racing single-instance opens. Route multi-instance requests explicitly.
Never pass terminal command channels, broad namespace or restored commands
to an ordinary app. Preserve Suzuri, reviewed command drafts and Doom.
Report startup failure, timeout, lost delivery and crash distinctly. Reap
jobs, windows, outstanding requests and charges on every exit path.

## 5. Documents and Sumi Edit

Sumi supplies scoped document handles, identity, version checks and
publication. Kami supplies user interaction. Open authorised documents
directly on cold start. A plain launch creates an untitled buffer only
when nothing is being opened or restored. Reopen focuses the last window.
Deduplicate by verified document identity. Save As acquires a destination
through a picker. Detect external changes before publication. Keep the
dirty buffer after failure or conflict. Never silently overwrite changes.
Share document state across views, with selection and scroll per view.
Prompt once for an affected dirty document. Support save, discard and
cancel during close, quit and session termination.

Sumi Edit uses Rust std, Kami UI and public Sumi APIs. Ship everyday text
editing, Unicode navigation, undo/redo, find/replace, open/save, tabs,
multiple windows, folder browsing and syntax highlighting in 9.11.
Opening a folder never enables build commands. Explicitly opening a project
file enables project UI. Neither action runs code. The mockup demonstrates
a diagnostic link with a simulated C build. Define the format, targets,
scripts, execution permissions and running tools in a later project design.
Keep kibi available on consoles. Extend this same editor with autosave,
draft recovery, richer history and comparison in 10.7. Keep document
services reusable by unrelated clients.

## 6. Integrated desktop

- **Resources.** Target an 8 GiB desktop on x86_64 and AArch64. Audit
  firmware maps, reserved regions, allocator accounting above 4 GiB,
  kernel mappings and guest job quotas. Size admission from observed
  peaks with five active consoles. Bound app jobs, roots, transient
  surfaces, queues, handles and pixels independently. Preserve shell and
  protected-session reserves. Refuse excess work cleanly and reclaim it.
- **Trust.** Make optional grants understandable and revocable. Group
  prompts, honour quiet denial and trusted stop. Protect login, lock and
  administration against capture, injected input, overlays and clipboard
  leakage. Expire live authority on user transition. Never infer consent
  from an icon, title, action name or command registration.
- **Exchange.** Negotiate clipboard and drag types lazily with bounded
  transfers. Cancel on provider death or expiry. Delete a move source only
  after confirmed destination publication. Support Open With and defaults
  by verified installation. Persist associations separately from grants.
- **Shell.** Follow the [visual checklist](../plans/2026-12-15-sumi-kura-desktop-roadmap.md#5-visual-acceptance-checklist)
  for boot, protected greeter, consoles, frames, bar, menus, launcher,
  switcher, tray, layouts, notifications, session and power actions.
  Use the approved theme and fonts. System icon experiments remain open.
  Defer destinations that depend on unavailable Phase 10 apps.
- **Persistence.** Separate per-user preferences, grants, placements and
  opt-in restoration. Revalidate installations and document access on
  restore. Clamp bounds to current work areas. Never restore popups,
  transient permissions, typed command drafts or executable commands.
  Failed state reads confer no authority.
- **Recovery.** Keep independent console access after display, service
  or storage loss. Preserve no-pool diagnostics. Require combined GPU and
  KuraFS evidence, including Stage 6 rescue, before release approval.

Host-side Cargo integration begins here. Publishing the full SDK, building
a native Rust toolchain on Sumi, software distribution, and completing
the remaining Phase 10 applications are separate milestones.
