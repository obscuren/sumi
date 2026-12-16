# Phase 9.6 — Drawing, typography and theme

[Design](../specs/2026-12-15-sumi-phase9_6-drawing-typography-theme-design.md)
· [Master plan](2026-12-14-sumi-phase9-desktop-master.md)

## Review before implementation

Checked at e9856f03. The frame lease already supplies a mutable buffer
and negotiates XRGB8888 or premultiplied ARGB8888. Preserve that boundary.
`sumi-blit` covers unsigned copies and clipping. Signed geometry must be
clipped before conversion. `sumi-glyphs` is a fixed-cell ASCII cache and
`sumi-font` supplies the build-time boot raster. Neither serves proportional
UI text. The mockup assets include Plex Regular, SemiBold and OFL text.
Keep the existing JetBrains Mono and console renderer. The current frame
renderer measures title text by boot cells. Upgrade the title path with
the same metrics as clients and measure the memory cost before enabling.
A stale theme must never change input geometry on its own.

The 9.5 integration run is on a separate frozen snapshot. User preference
loading and cross-session reset need an authenticated session in 9.9.
No dependency on the separate Kura branch is needed for drawing.

## A. Safe rasterisation

1. [x] Add host-tested `user-std/sumi-gfx` to members and default members.
   Start with invalid lengths and strides, extreme signed coordinates,
   nested clipping, zero area, guard pixels and a reference compositor.
2. [x] Implement checked views over slices, scaled fills, outlines, bevels,
   clipped lines, source-over, masks and bounded image sampling. Check an
   ordinary frame and an alpha frame. Exercise fractional alpha and padded
   images. Ensure huge invisible work is bounded by the destination.
3. [x] Run host tests, scoped Clippy and the Sumi cross-build. Commit A.

Seven host tests passed, including 500 deterministic clipped-versus-full
comparisons on odd physical sizes at 1× and 2× and every source alpha on
both formats. Strict crate Clippy and the Sumi release build passed. These
are slice-level checks. Real frame and screenshot evidence belongs to D.

## B. Typography

1. [x] Test fixed-cell and proportional advances, bearings, kerning,
   truncation, fallback, missing glyphs, repeated calls at both scales,
   long text and cache pressure. Mark unsupported coverage explicitly.
2. [x] Add reviewed OFL assets under `assets/fonts`. Implement shared
   measurement and rendering in `sumi-gfx`. Reserve per-client cache limits.
   Keep the terminal cell path and kernel independent. Cross-build and
   commit B.

Twelve graphics tests passed including proportional and fixed text, kerning,
negative bearings, fallback and truncation at grapheme boundaries. A line
accepts up to 8192 UTF-8 bytes. Each mask cache retains at most 512 entries
and 256 KiB of coverage. Lazy built-in fonts are shared within the process.
Neither the font outlines nor the bounded line layouts are counted as mask
bytes. The three current faces do not cover Japanese or emoji generally.
The missing cluster test requires one replacement per unsupported cluster.
Complex shaping is not advertised. Strict Clippy and the release cross-build
passed. Guest memory and gallery review remain in D.

## C. Appearance and events

1. [x] Test delayed delivery, token destruction, removing a later observer,
   registering during a callback, reposting, stale targets and full queues.
   Implement typed local notifications in `sumi-app`. Check delegate and
   explicit-loop parity for change events.
2. [x] Test immutable revisioned snapshots, fallback after malformed settings,
   cursor hotspots, old revisions, language and region lookup, formatting and
   mirrored placement. Implement roles and display invalidation in
   `sumi-gfx` using `sumi-style` constants. Do not read an ambient home.
3. [x] Connect appearance to frame and client painting. Preserve desktop
   authority and window management behaviour. Check host and Sumi builds,
   then commit each independently verified part.

C1 passed 14 dispatcher and 29 broker tests, strict scoped Clippy and
both Sumi builds. The centre has separate limits of 64 pending values and
64 subscriptions. Only a centre explicitly created with `latest()` can
coalesce. The dispatcher checks the entire launch identity and independent
revision sequences. A retired launch cannot receive stale revisions.

C2 passed 15 graphics tests, strict Clippy and the release cross-build.
Session zero stays on the system theme. Preferences are a complete set
of line-separated key=value overrides up to 1024 bytes with locale, font
size, mono size, spacing and seal colour. Unknown, repeated or invalid
fields reject the change. Regional tests cover US English and Dutch
number and date formats, language fallback, and mirrored leading placement.
Ten named masks expose a hotspot, outline and fill. Application-selected
cursor transport and authenticated preference loading remain separate.

C3 uses the shared title layout and cursor mask in windowd. Title changes
and appearance changes rasterise bounded coverage once. The existing
recovery menu keeps its fixed boot raster. Both Sumi builds, strict Clippy,
the configuration checks, 15 graphics tests and 82 server tests plus two
integration tests passed. The first large guest reached 9583 sampled server
frames and 4665 launcher frames. The revised bound dedicates 2012 pages
to server overhead including only the title face. Untrusted titles cannot
load another face. Move 512 frames from the test launcher to the server
for caps of 5888 and 11520 respectively. Keep the aggregate, image credits
and console reserve unchanged. D repeats both guest sizes at these limits.

## D. Visual and integration review

1. [x] Render and inspect the same gallery at 1× and 2×, with long text,
   missing characters, a local change, a custom surface, all cursor shapes
   and both active and inactive chrome. Verify pixels and input geometry.
   Use `windowtest` and `xtask/src/desktop` on the disposable image only.
2. [x] Run both guest sizes, recovery, controls and the four-job suite.
   Review frame timing and memory. Record actual coverage, deferred
   integrations and invariants. Commit stage close.

D1 adds a separate user-std gallery executable to the disposable image
only. On an empty F6 desktop press W. C changes the local language,
font size and seal colour. Keys 1 and 2 change the application's raster
scale. F4 closes it. Headless checks compare the seal, background and
independent drawing across three captures. The 1280×800 guest and reboot
passed. Review caught a spacing issue with decomposed acute accents.
The keyboard's Latin grave and acute pairs now use the same glyph masks
as their composed forms while retaining original byte offsets. The new
test failed before the change and passed afterwards in all three faces.
Japanese characters in this fixture deliberately show three replacements.
There is no claim of general Japanese coverage or system-wide scale change.

The initial launch incorrectly inventoried handles after consuming them.
It now checks first. A stricter failure check also found the controller
starting before its review node was published. Put appd first and verify
no controller crash. The extra disposable binary left 91736 root frames.
Check at least 91648 in the actual desktop boot and at configuration time.
Reduce the isolated appd cap by 256 to 1536 frames, preserving the 16384
frame allowance outside desktop, driver, display and console budgets.
The normal-image floor remains 92000.

D2 verified the frozen D1 tree at 2b712326. The full four-job suite
passed in 521.9 seconds including 404.7 seconds of guest checks. The
control took 6.8 seconds, 1280×800 took 88.2, 1920×1200 took 107.1 and
the fault cases took 23.2. The lowest sampled free count was 27583
frames. Sampled peaks were 9585 for windowd, 14239 for dispd, 4665 for
windowtest and 647 for appd. The captured gallery now renders both
forms of the acute accent correctly. The three Japanese replacements
are expected. The per-user settings source still requires the 9.9
session. Scale two in the gallery exercises drawing within the same
display, without a second physical display.

### Rasterisation update in 9.8 B2a

The graphical text engine now borrows tables with ttf-parser and uses
ab_glyph_rasterizer only on a coverage cache miss. This avoids preparing
two entire faces for a small panel. The separate boot font path is
unchanged. See 9.8 B2a for guest measurements.

## Failure and rollback

Reject invalid surfaces before touching memory. Enforce all budgets before
allocation. Keep the system snapshot if replacing it fails. Discard old
session events and use the boot raster when the UI font is unavailable.
Revert gallery wiring and frame integration first. The wire protocol,
ordinary buffer leases and console recovery remain usable independently.
