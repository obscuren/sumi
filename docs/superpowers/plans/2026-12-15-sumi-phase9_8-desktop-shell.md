# Phase 9.8 — Desktop shell implementation plan

[Design](../specs/2026-12-15-sumi-phase9_8-desktop-shell-design.md) ·
[Master plan](2026-12-14-sumi-phase9-desktop-master.md)

## Review

Reviewed at 7987b4cb, based on main at 7d689898. Kura stage 4 has its own branch and an unmerged image
migration. Continue on the isolated 512 MiB image. Keep the system and
home origin checks in the broker. Use explicit rescan and the existing
static pinning path until watch recovery and sealed code are available.
Leave the normal console image independent.

Current findings from the service boundaries and tests follow.

- `dispd/src/program/desktop.rs` attaches a seat with the text area height.
  Geometry, copy size, bounds, cursor limits, damage, restoration and
  protected review have to change together. Keep the console row for
  ordinary console sessions. Check the last pixel row and stride padding.
- `windowd::budget` admits two worst-case root families. Each has a
  separate launch lease. Charging each shell role as another fullscreen
  family would exceed that budget. Classify surfaces before Hello and
  before allocating buffers. Bound areas, children, event backlogs, kernel
  queues and the number of simultaneous small clients. Verify rejection
  of an attempt to grow a small surface into an uncharged fullscreen one.
- `sumi_proto::window::desktop` already defines observation, snapshot,
  resync, pick, manage, hotkey, role and shortcut. The server implements
  several roles as passive. A live panel needs pointer routing without
  stealing document focus. A silent tray host needs a registry and
  placement contract. A shortcut fixed in the server must yield to a
  live authorised shell component while retaining its fallback.
- `appd` holds the admission lease. It can narrow three existing grants.
  Extend the signed-in issuer's role profiles explicitly. An application
  requesting ordinary geometry access must never inherit shell operations.
  Confirm the actual stamp on every service channel. The 9.7 semantic
  route and local commands do not grant raw injection or screen capture.
- The bar, tray, switcher and launcher are independent Rust std programs.
  Reuse common client code and assets. Measure the effect of every extra
  ELF on the boot memory floor. Use shared code in one executable with
  distinct jobs where it materially reduces duplication. Keep a test
  program's temporary capabilities out of the shipped launch path.

## A. Output and recovery

1. [x] Add failing geometry and ownership tests. Give the F6 attachment
   full height, including the last row, at both resolutions. Keep the row
   on F1–F5 and F12. Check failed attachment, stride, hidden submissions,
   stale completion, switching mid-copy and recovery.
2. [x] Preserve the trusted row and exclusive input over protected content.
   Redraw the desktop on resume. Update the seat and geometry acceptance
   cases and capture the entire fullscreen output. Run the control, fault,
   ordinary and large guests. Commit the verified change.
3. [x] Budget the small surface class. Bind grants to leases, reject
   ungranted roles and excess size, bound the copy pool and keep the
   minimum console allowance. Test stale leases and release under stress.

### A1–A2 evidence

The 1280 × 800 and 1920 × 1200 guests have 1,000 and 2,250 seat pages.
The compositor owns every scanline only on an enabled desktop. The
protected consent capture checks the face, seal and selected colours on
the restored strip. The full-output pixel test checks the final pixel
of the fullscreen client. Ordinary maximisation still subtracts the
frame. The first runs exposed stale snapped-height expectations, which
were corrected to 768 and 1,168 content pixels before repeating both
guests and their reboots. The control and fault boots also passed.

The focused run passed 461 root tests, 347 desktop tests and 86 default
windowd tests, strict desktop Clippy and both Sumi builds. In the large
boot windowd peaked at 9,751 frames. The smallest sampled number of
free root frames was 29,163. Reassigned 56 frames from the test launcher
to the compositor for the extra seat pixels. The console budgets and
the system headroom requirement remain unchanged.

### A3 evidence

A single unrestricted client can fill three 64-entry inbound queues
with 64 KiB messages. Two such families plus service and reply costs
already use the 34 MiB kernel allowance. Even one extra pair charged to
the server exceeds it. Keep the kernel unchanged. On the private startup
channel each component supplies two fresh channel pairs. The creator
pays for queues. Only the authenticated issuer chooses the profile
and binds the process from its job. A successful join returns the
usual window endpoint. Generic scope messages refuse component leases.

Reserve 80 pages for the bar, 16 for the tray, 192 for the launcher
and 96 for the switcher. There is one slot per profile. Reject child
creation, ordinary maps, oversized roles, shape and fullscreen. Keep
the two ordinary families and the full candidate pool. The revised
limits are 11,960 pages for windowd, 4,920 for the launcher test
subtree and 2,064 for the isolated broker subtree. The console budgets,
root floor and 16,384-frame margin are unchanged.

Both guest sizes and their reboots passed. Each joined three new
panel jobs, denied fullscreen, resize past the cap, unrelated roles,
identity and generic scope access, checked a permitted list and
retired the leases. The large boot reported 91,740 root frames with
at least 29,442 sampled free. The focused run passed 461 root, 349
desktop and 88 default windowd tests, strict desktop Clippy and
both Sumi builds. The issuer is still a fixture. The installed session
must supply trusted profiles independently of bundle manifests.

## B. Public shell clients

1. [x] Test panel and tray placement, hit testing, invalidation of the old
   work area, fullscreen occlusion, modal and key focus. Test the public
   subscription and management interface with a second implementation.
2. [x] Draw the bottom bar using theme metrics. Use a single measured
   layout for painting and hit testing. Exercise window switching, menus,
   polite close, full labels, overflow, desktops, clock and empty states.
   Verify changes from a different client. Commit the bar.
3. [x] Bind the launcher and switcher shortcuts through public requests.
   Test activation, repeats, lost modifier release, Escape, cancellation
   on seat loss, component death and duplicate bindings. Implement the
   recent-first switcher and keyboard-only launcher. Check stable IDs
   across rescans, ambiguous matches and unavailable programs. Verify
   a brokered launch and Reopen. Commit each component.
4. [ ] Add tray registry publication, replacement, host rediscovery,
   tooltip and owner activation. Check a background utility with no
   windows and another with a last-window decision. Expose a way to
   stop background apps that survives loss of the bar.

### B1 evidence

The panel and tray get local pointer events on an empty desktop and
while an application keeps keyboard focus. A captured button has a
matching release even outside the strip. A leave at release ends the
hover. A seat reset cancels the grab. Tray placement is relative to
the right edge. Fullscreen covers both independently of mapping order.
The new negotiated Workspace event follows a list subscription only
when the observer has unrestricted desktop switching authority. It
carries the current desktop, count and active family root, with zero
for no active application.

Desktop, default and protocol tests, Clippy, both guest builds, the
fault guest and the 1280 × 800 guest passed. Each of three replacement
test panels mapped, observed a list excluding itself, switched away
and back using the public interface and waited for presentation before
destroying its surface. No process or keyboard access was granted.

### B2a evidence

The bar uses a shared layout for drawing and hit testing, live workspace
and title observations, and a civil clock from a brokered sample. Both
guest sizes passed with the original memory ceilings. Restarting the
bar around a running Colour Study preserved its window and input. The
replacement switched desktops, minimised and restored the window, and
observed its polite close. The isolated guest launches the bar as a
separate job from the gallery binary to share embedded assets on disk.
The standalone bar builds from the same library.

The first run ran out of memory. A diagnostic allocation showed 1556
pages for the bar at 1280 × 800. Switching to on-demand glyph outlines
reduced this to 414 pages and used 451 at 1920 × 1200. The diagnostic
allocation was removed. Focused tests passed (471 root, 358 desktop,
91 default window server), as did strict desktop Clippy and both Sumi
builds. Popup menus and menu-driven actions follow in B2b.

### B2b evidence

An actual panel release authorises one popup for two seconds. A popup
uses a client-owned pair, a separate surface and a maximum of 64 pages
of retained pixels. Reassigning 32 pages each from the launcher and
switcher keeps the shell total at 384. Its key focus leaves the active
application identity intact. Escape, an outside press, seat loss or
parent loss retires the popup. Menu actions refer to live stable IDs.
Restore activates a minimised window. It does not resize a parked one.

Both guest sizes passed, including a Sumi menu on an empty workspace,
Escape dismissal, window context menu and keyboard polite close. The
large run also contains the correction for restoring a minimised window.
Captures are sumi-menu.png and window-actions.png. Host counts were
471 root, 363 desktop and 93 default server checks. Clippy and release
builds passed. Long titles are clipped at a grapheme boundary. Full
title disclosure and program destinations still need follow-up.

### B3a evidence

Only an issuer-granted profile may reserve its own Super+Tab or
Super+Space chooser. The existing extension bindings remain separate.
The server withdraws a preview on completion, cancellation, timeout,
unregistration, reset or client loss. A switcher stays passive and a
launcher can receive keys only during its invocation. A lost modifier
release cancels the preview after ten seconds. An open launcher expires
after two minutes. Super+Enter dispatches the terminal request to a
registered launcher. No command line is derived from its text.

Host tests exercised the two chords, duplicates, repeats, Escape, timeout,
seat reset and removal. Protocol, desktop, default, Clippy and Sumi
build checks passed, as did the control and fault boots. The next steps
exercise those transitions with real client jobs.

### B3b evidence

The standalone switcher observes titles and workspaces, keeps recent
IDs across desktops and freezes their order for one invocation. It
activates the selected ID once on release. The guest killed it during
preview with two Colour Study processes and the bar alive. Its replacement
acquired the same shortcut, previewed the same target and observed the
activation. Both sizes passed including the reboot. The first 1280 run
waited for an earlier ready message after a later frame. The corrected
check observes registration immediately after replacing the bar. No
checks were removed. The large first boot took about 117 seconds. Two
equal document titles are visually ambiguous in switcher.png even
though identity checks passed. Follow up with distinct display labels.

### B3c evidence

The launcher uses a dedicated channel to appd and gets program labels,
availability and opaque keys. It has no issuer, directory or executable
handle. Refresh invalidates any key whose directory, manifest or code
changes. Submission compares the selected identity with the exact code
set being pinned. The current broker covers one home origin with static
programs. A trusted system terminal binding, command origin, discovery
watch and installed system origin remain outstanding.

Host tests cover refusal, exact selection, hostile packets, changed
identities, unavailable entries, scrolling, equal titles and aliases.
The guest opened Super+Space, searched for Notes, launched it and
received a handled Reopen for the same instance. Both sizes passed,
including reboot. The first two search letters matched Snow as well.
Typing three letters makes the expected one-result check meaningful.
The full input script has a 150 s allowance after measuring 117 s
before adding launcher steps. Control, fault and reboot deadlines
are unchanged. The bar and switcher now disambiguate equal titles.
Host totals were 471 root, 374 desktop and 97 default server checks.
Strict client and service Clippy and both Sumi builds passed.

### B4a evidence

Meter.app started at login without a window or a surface endpoint,
registered its icon and outlived its first host. A replacement found
the same item. The tooltip appeared on hover. A click delivered Reopen
to the original process, which replaced the icon and invalidated the
prior token. A right click and explicit confirmation delivered Quit.
The host removed the entry when the app exited. Both guest sizes and
reboots passed. The large first boot took 126 seconds. Host totals
were 471 root, 378 desktop and 97 default window checks, with strict
Clippy and both release builds. The session owns at most six icons and
two per app. Each has a bounded label and a twelve-pixel monochrome
mask. Existing Fude listing and quit remain independent of the bar
for authorised issuers. Check last-window policy and the authenticated
session path separately before claiming the full B4 exit.

## C. Attention and automation

1. [ ] Implement scoped notices, quiet mode, bounded history, replacement,
   progress, expiry and dismissal. Test identity collisions across apps
   and sessions, stale action clicks, rollback on queue exhaustion,
   protected suppression and logout cleanup. Connect actions to live I2
   declarations. Commit the service and client checks.
2. [x] Add a protected indication and an independently handled stop
   operation first. Test denial and revocation without a shell. Only
   then allow scoped capture or automation. Reject protected surfaces,
   stale grants and synthetic privilege escalation. Verify removal
   before acknowledgement.

**C1 evidence.** The broker accepts four notices per owner and sixteen
per session with 8 KiB aggregate payload, 32 history entries, one
optional zero-argument action and a five-minute maximum lifetime. Quiet
mode survives host replacement. Both desktop sizes and the second boots
passed. Meter replaced 40% with 100%, rejected an undeclared method and
received the registered action from a click before exiting. The preview
shows sender, title and progress. The full history viewer is deferred.
The focused suites passed 471 root, 382 desktop and 97 default window
tests, strict client lint and both guest builds. Authenticated logout
and cross-login isolation still need session verification.

**C2a evidence.** The private seat carries at most one approved
operation and an exact generation and launch pair. The display offers
no persistent choice. It draws its own stop instruction and clips
presentation above it. Ctrl+Alt+Esc, a lost requester, device loss, a
console switch or a protected prompt withdraws access. The stopping
warning remains until the window server submits a frame for the new
epoch. No client operation is enabled in this commit. Tests passed
for denial, held keys, stale frames and clipped output without a shell.
The focused suites passed 472 root, 386 desktop and 97 default window
tests, strict client lint, both release builds and the desktop-off and
fault boots.

**C2b evidence.** The two desktop boots and their reboots passed. With
no shell, two separately admitted applications received no shared
namespace. After denial, an explicit one-time approval let Reader
retrieve a 32 × 32 tile of Canvas underneath its own window. The
protected row survived presentation. Ctrl+Alt+Esc invalidated old
requests. A separate automation approval allowed the single opted-in
command, delivered as a synthetic event. The other command and capture
were refused. Closing the review endpoint revoked the command. No
sensitive operation waits in the server's outbound queue.

Capture uses at most 1,024 pixels per request, checks a commit revision
and never samples display memory. An operation needs a visible ordinary
target on the same desktop. The test broker selects the pair. User-facing
selection of live applications needs the authenticated session.
Focused checks passed 472 root, 388 desktop and 99 default window tests,
strict lint and both release builds. The large boot reported 91,671
root frames and a 9,174 frame peak for windowd.

## D. Integration

1. [ ] Start the ordinary clients in distinct jobs on the isolated image.
   Replace each while an application keeps presenting. Verify focus,
   tray state, work area, input and shortcuts with the old job gone.
   Capture mockups 06–10 equivalents at 1280×800 and 1920×1200.
2. [x] Compare captures and memory samples. Recheck all consoles,
   foreground borrowers, protected review and keyboard recovery. Run
   host tests, Clippy, release builds and the full four-job regression.
   Update invariant and master ledgers. Identify any blocked integration
   work explicitly before moving to 9.9.

### D1 evidence

The 1280 × 800 guest and its second boot passed. After a successful
cold launch the test killed the launcher while it held the chooser
and the application was still running. A replacement reopened the
same verified instance. Long context titles now have measured pages
with Left, Right and clickable arrows. The host checks a multibyte
title, combining marks, a cancelled click and stable menu bounds.
The focused suites passed 472 root, 389 desktop and 99 default window
tests. Strict desktop Clippy and both Sumi builds passed.

### D2 regression and visual review

The frozen d9b07b97 checkout passed `cargo xtask test --jobs 4` in
545.1 seconds. Guest checks used 420.0 seconds across four jobs.
Desktop, large desktop, off and fault checks took 121.3, 143.8, 6.8
and 23.1 seconds respectively. Both desktop checks exercised replacement
of the launcher with a running instance, both sensitive grants, and
the reboot. The large image started with 91,670 frames. The smallest
sample across desktop runs was 29,665 free. The maximum measured
window server footprint was 9,176 frames.

| Reference | Actual capture | Review |
|---|---|---|
| 06 | bar.png | Full output, occupied workspace, pressed task, inset clock and tray area. The isolated image uses Colour study for the open application. |
| 07 | sumi-menu.png | Upward menu and selection highlight. Only available desktop and window destinations are present. |
| 08 | switcher.png | Centred keyboard list with desktop numbers and distinct prefixes for two identically titled windows. |
| 09 | gallery.png, controls.png | The drawing and controls fixtures show type and bevels. There is no interactive Settings sheet yet. |
| 10 | programs.png, filtered.png | Search, list and keyboard hints. Typed commands and a trusted terminal depend on 9.9. |

The display-off and fault runs, login and admin checks and console
borrow tests passed. These captures exercise separate client lifetimes.
They do not yet show all four roles alive in a signed-in user session.
Keep B4 and D1 integration open for the 9.9 background and login
tests. Route final comparison and reproducible release evidence to 9.10.

## Failure and rollback

Revoke roles and stop new grants first. Retire shell jobs, restore
fallback shortcuts and recalculate work areas. If loss of a service
cannot be made safe, release F6 to a known console. Never fall back to
granting a client the display, broad namespace or issuer authority.
