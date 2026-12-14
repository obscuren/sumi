# Phase 9.3 — Safe and responsive composition

14 December 2026 · [Graphical contract](2026-12-14-sumi-phase9_1-graphical-api-design.md) §§6–7 · [Lifecycle](2026-12-14-sumi-phase9_1a-application-lifecycle-design.md) · [Plan](../plans/2026-12-14-sumi-phase9_3-composition.md)

## Observable contract

Two independent applications can display overlapping windows. Either can
redraw or exit without disturbing the other's content or commit credit.
Changing the front window preserves the exposed parts of the back one.
Console switching still works when either client or the compositor stalls.
The normal console image does not depend on these services.

Keep `dispd` in charge of selection, the trusted row, raw input and the
physical framebuffer. `windowd` owns the current scene and the single seat
submission. It may read an app's registered buffer only on that app's
accepted commit. The controller remains the source of process identity
until app launch moves to 9.5. Authority never follows a copied channel.

## Scene, damage and pixels

Keep small immutable snapshots of the ordered geometry, identity, commit,
source extent and focus at submission and presentation. Pending scene
changes never modify the submitted seat pixels. Keep complete retained
content separately. Destroying a surface can free its private content
immediately after cancelling a partial read. A submitted seat copy owns no
references into that content.

Work in half-open physical pixel coordinates on the current 1× seat. Paint
desk, intersecting layers from back to front and the cursor last. Decorations
are opaque. Clip the last complete source to the new destination during
resize and fill the uncovered part with the frame face colour. Never read a
destination-sized strip out of a smaller source.

A new optional protocol feature negotiates little-endian premultiplied
ARGB8888, with bytes B G R A. An old peer requesting no features retains
the v1 opaque XRGB8888 behaviour. Keep the existing request sizes. Ignore
the X byte. For each alpha channel value `a`, compose each colour component
as `min(s,a) + (d*(255-a)+127)/255` using wider integer arithmetic. This
also bounds malformed input. Alpha zero leaves the underlying colour intact.
Hit testing stays geometric. Alpha gives no input or capture authority.

A fully opaque higher layer can hide a lower one. An alpha layer cannot
prove coverage. Skip proven occlusion and suppress frame opportunities for
hidden clients. Conservative overdraw is safe when coverage is uncertain.
Re-exposure grants one redraw opportunity. Reconstruct changed old and new
bounds, stacking changes, both cursor bounds and focus changes relative to
the last presented scene. Overflow falls back to the full seat. A fresh
epoch has no history. Keep a full redraw reference for differential tests.

## Scheduling and lifetime

Use bounded `vmo_read` strips for mutable foreign pixels. The single-client
[measurements](../plans/2026-12-14-sumi-phase9_2-milestone-d.md) put the
initial read and conversion near 2.5 ms. Retaining this path keeps mutable
foreign pages out of shared Rust references. Reconsider mapping only after
measuring contention. A failed read discards only its candidate.

Each ready client can make progress in a dispatcher turn. One client with
a full output queue must never hold a global admission lock. A commit
reserves private candidate memory before acceptance. Release after the
last read. Associate only represented commits with a submission and finish
each one against its own surface and epoch. If visibility changes, invalidate
unshown work explicitly. The seat still waits for the matching acknowledgement.
A late completion for a retired launch cannot affect a successor.

## Resource envelope

The §7 ceilings of 32 surfaces and 48 MiB per application, 128 surfaces and
128 MiB per session remain upper bounds. The measured 512 MiB configuration
may impose tighter limits. Initially charge a worst-case surface reservation
per admitted launch. One ordinary surface can retain three registered
buffers across a resize, two of current size, one candidate, one retained
image and one pending commit. At 800 × 600 a page-rounded buffer is 469
pages. The compositor must also fit a 2,194 page seat, service memory,
bounded queues and recovery slack. Reserve channel creator costs for both
directions, including bytes and transferred handles. Keep the controller's
report channels within its own job. Do not raise a limit by reducing
console reserves.

Deny excess admission before allocating or transferring an endpoint.
Failed growth preserves the previous image. Bound decoder work, message
length, outstanding requests, event delivery and retries. On loss, retire
only the affected connection and return its charges. Without the controller,
revoke every launch it vouched for. The display seat outlives that controller.

## Acceptance and review

- Compare incremental and full results after every operation of seeded
  traces, including reorder, partial overlap, edges, cursor, disappearance,
  occlusion, alternate formats and padded rows. Check alpha arithmetic
  independently and preserve stride padding.
- In QEMU verify pixels in exposed and covered regions, release counts,
  resumption, client exit, slow and stalled peers, actual admission failure,
  return to an empty desk and console recovery. Keep the 9.2 boot cases.
- Record copy time, charged pages, kernel bytes and observed residual usage.
  A resource cap is a refusal threshold. A sample is a lower bound on a peak.
- This stage adds just enough placement and focus for independent clients.
  Roles, logical outputs, workspaces, text composition and programmable
  management belong to 9.4. No desktop permissions are inferred from visibility.
