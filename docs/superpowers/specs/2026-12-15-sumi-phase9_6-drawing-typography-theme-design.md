# Phase 9.6 — Drawing, typography and theme

Reviewed at e9856f03 against [desktop §5](2026-12-06-desktop-design.md#5-the-style-system),
[9.1](2026-12-14-sumi-phase9_1-graphical-api-design.md) and 9.1a §§5 and 10.
The [implementation plan](../plans/2026-12-15-sumi-phase9_6-drawing-typography-theme.md)
owns sequencing and evidence.

## 1. Boundary

A normal Rust std client borrows its current pixel slice or an owned
offscreen surface. It chooses the drawing library, theme and widget policy.
The library has no job, broker, filesystem or window authority. No handles,
pixel addresses or font parsers cross the kernel ABI. Components that draw
system chrome can use the same style and text measurements without accepting
client drawing instructions. Keep the boot raster independent.

## 2. Pixels

Use top-left logical coordinates and half-open rectangles. A scale of one
or two maps a logical edge to the corresponding physical edge. Clip in
physical pixels before iteration, including lines whose endpoints lie far
outside the surface. Widen before multiplying or adding. A checked view
validates width, height, pitch and backing length once. Empty intersections
are no-ops. Never touch row padding. A clip can only narrow its parent.

Input colours are straight sRGB bytes. Store AARRGGBB premultiplied samples
for alpha layers and opaque samples for ordinary content. Convert once
and use integer source-over rounding consistently with windowd. Support
solid fills, outlines, one-unit lines, raised and sunken edges, masks and
nearest-neighbour images. Bound source reads, including partial clips and
nonzero strides. Only explicit clears replace destination alpha. Damage is
a conservative physical bounding box of issued writes. The client owns
presentation and buffer release.

## 3. Text

Use the approved JetBrains Mono Regular at 14 logical pixels for fixed
text and the proposed IBM Plex Sans Regular and SemiBold at 13 for UI.
Use the repository's OFL assets and include licence texts. Keep boot and
existing console metrics stable. `fontdue` provides unhinted grayscale
masks. Share the same layout for measurement and rasterisation, align by
baseline, include negative bearings, retain fractional advances until
placement and use kerning within a face. Scale rasterisation with output.
Cache immutable coverage by face, size and glyph, independent of tint.
Limit entries and total mask bytes. Never parse app-supplied font files
inside a privileged service.

Use Unicode scalars for lookup, UTF-8 byte ranges for offsets and grapheme
boundaries for truncation and editing. Explicit fallback runs before the
visible missing glyph. Bound input length and report missing clusters.
Do not present unsupported complex shaping as correct typography. Provide
direction-aware leading and trailing layout, preserving logical order.
Full bidi shaping and extended font packs require a separate coverage
review before advertising those locales.

## 4. Appearance and locale

Use an immutable snapshot with version, monotonically increasing session
revision, system role colours from `sumi-style`, metrics, font roles and
named cursors with validated hotspots. Draw the pointer after composition.
Use the system snapshot before login and for protected surfaces. Apply a
bounded validated preference change atomically within one user session.
Invalid, missing or unsupported data falls back to system defaults.
Applications cannot change system settings by publishing a local event.
9.9 owns the authenticated Kura read and teardown. No fixture should look
up an ambient home directory.

Translation keys are stable. Resolve region then language then the system
default. Preserve a visible key for missing translations. Supply explicit
number, date and time formatting for supported regions, independent of
protocol encoding. Theme, locale and display changes arrive as coherent
snapshots. Invalidate affected metrics, layout and pixels before drawing.
Keep custom imagery independent of role changes.

## 5. Delivery

The typed local notification centre belongs to `sumi-app`. Publish after
applying a transition. A main-thread turn consumes at most one queued
value. Freeze the delivery list for that turn, check liveness immediately
before each call and skip dropped targets. Drop a token to unsubscribe.
New subscriptions cannot observe the current delivery. Posts made during
a callback run on subsequent turns. Reject recursive pumping. Bound
subscriptions and pending values. Only explicitly replaceable states
coalesce. Return failed posts to the producer. No implicit IPC or policy
authority. The delegate and explicit event loop use the same state.

## 6. Review

Compare reference pixels, cache use, measurement, observer order and
gallery output at both scales. Exercise real Sumi frames as well as padded
offscreen slices. Preserve raw-client pixel and desktop recovery checks.
Use the test image until appearance and login authority are integrated.
