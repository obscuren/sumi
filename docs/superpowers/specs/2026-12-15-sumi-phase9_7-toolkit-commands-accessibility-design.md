# Phase 9.7 — Toolkit, commands and accessibility

[Implementation plan](../plans/2026-12-15-sumi-phase9_7-toolkit-commands-accessibility.md)
· [Graphical API](2026-12-14-sumi-phase9_1-graphical-api-design.md)
· [Application lifecycle](2026-12-14-sumi-phase9_1a-application-lifecycle-design.md)

## 1. Scope

Provide a retained client library, `sumi-ui`, using std, `sumi-gfx` and
the existing main-thread event model. Widget construction, layout, editing,
command validation and semantic publication happen inside the application.
The server routes surfaces and input. It never needs a widget tree to paint.
Raw games, custom applications and the recovery menu remain independent.
The gallery and editor exercise the same API as subsequent applications.
They remain exclusive to the disposable image.

## 2. Layout and interaction

Each root owns a bounded acyclic tree with stable IDs. Retiring a subtree
invalidates focus, pressed state, pending callbacks and semantic targets.
Never reuse an ID for a different object within a root generation.
The application can assemble a tree declaratively. Labels are translated
before measurement. Measure bottom up at the current scale. Arrange top
down inside the parent's available logical bounds. Rows, columns, grids,
splitters and scroll areas clip children. Preserve minimum content sizes
by clipping or scrolling on shortage. Distribute surplus by weight with
deterministic rounding. Reverse leading placement when the locale requires.
Never use a wrapped unsigned coordinate as an array offset.

Keep hit testing and semantic bounds consistent with painting. Paint
invalidated old and new bounds only when the buffer's retained content
is known. Repaint a whole newly leased buffer otherwise. Focus proceeds
in declared order, skipping hidden and disabled subtrees. Restrict traversal
to the active modal. Reset transient pointer state and preedit on loss of
focus or seat. Ordinary keys go to navigation and commands. Only committed
text changes a field. Limit editable content. Use UTF-8 grapheme boundaries
for movement, deletion and selection. Protected fields withhold value,
clipboard, primary selection, history and debug text. Custom canvases own
their pixels within a clip and can supply equivalent semantics.

## 3. Commands

A command has a stable standard or namespaced identifier, argument type,
localised label and optional shortcut. Menus, buttons, keyboard shortcuts
and palettes request the same validation. Start from the first responder or
explicit context origin. Visit ancestors, document, key delegate and eligible
associated main document and delegate, then the app and framework defaults.
Respect modal and explicit-target boundaries. Reject cycles and visit a
shared target once. Unsupported continues, disabled stops, enabled chooses
the target. Retain the origin and revalidate the selected target immediately
before dispatch. Once accepted, no fallthrough or automatic retry. An
exported I2 action needs a separate manifest and live registration.

## 4. Accessibility and transfers

A semantic snapshot identifies its session, surface generation and revision.
Publish roles, labels, safe values, clipped bounds, focus, state,
relationships and supported actions within fixed limits. What is scrolled
out of sight comes last and without bounds, and its texts are only counted.
What the app itself hides is left out.
No trusted surface or secret value enters the result. Consumers resynchronise
on a missed revision. Scrolling and sorting do not raise the revision, and a
focus move does only if it changes what is selected. With an equal revision
the content is the same, but what of it is given, its places, the order of
rows and the focus can differ. The newer snapshot replaces the older one
whole. The broker binds inspection and invocation separately
to a caller and target. Invocation carries a synthetic origin. Never derive
raw input authority from either permission. Reject stale, disabled or
out-of-scope targets again at the receiver.

A session retains bounded type offers and provider identities. Read bytes
only after a genuine paste request or an accepted drop. Keep clipboard and
optional primary selection separate. Hover discloses advertised types only.
Bind grants to session, source, destination, operation and offer generation.
Disconnect, replacement, cancellation or logout retires dependent requests.
A move permits source deletion only after destination success. Uncertain
completion retains the source. Never convert a received path string into
a file capability.

## 5. Documents and picker

The picker is a trusted participant. Enumerate within the issuer's granted
directory, bind the selection to an open object and confirm replacement
against the previously seen version. Apply the 9.5 data-only restriction.
A cancellation, dead service, conflict or incomplete write cannot silently
adopt a different file. For a larger document require bounded staging and
atomic publication before lifting the current 30 KiB ceiling.

The fixture document model owns a revision, saved revision, binding, views
and one save in progress. A save holds an immutable snapshot. Keep later
edits dirty on completion. Adopt a Save As destination only after success.
Closing one of two views needs no discard prompt. Repeat last-view close
requests share the same decision. Cancel preserves the model. A failed
or uncertain save never authorises discard. Reserve recent items, history,
recovery UI and a reusable document framework for Phase 10.

## 6. Readiness

Require keyboard-only open, edit and save, an authorised semantic Save,
separate refusal of unauthorised reads and invocation, a dead transfer
provider and a cancelled move. Test both scales and the ordinary window
lease. No test endpoint or consent bypass enters the normal image.
