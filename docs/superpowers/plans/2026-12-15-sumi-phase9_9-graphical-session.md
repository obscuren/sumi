# Phase 9.9 — Graphical session and Suzuri implementation plan

[Design](../specs/2026-12-15-sumi-phase9_9-graphical-session-design.md) ·
[Master plan](2026-12-14-sumi-phase9-desktop-master.md)

## Review and sequencing

Reviewed against d9b07b97 and the approved 9.1 and 9.1a contracts.
`main` is 7d689898. Kura stage 4 has an unmerged image migration at
38d6bdbe. Recheck before enabling any new persistent or installed
launch path. Keep separate commits and full guest acceptance runs.
Exercise independent pieces on the isolated image as integration
dependencies become available. Record exactly which paths were run.

- The five existing `logind` slots reserve console startup memory.
  A sixth login must not divide or consume those reserves. Start with
  the session state machine, including the case where a graphical job
  cannot be admitted. Measure both kernel and frame pressure. The
  isolated root has only a few frames beyond the measured image floor.
  Reprice the service budget before growing the image.
- `Session::lock` currently cancels queued work. The driver also has
  pending replies, approval requests, tray entries, notices and actions.
  Keep a separate prepare gate. Aborting logout must leave queued work,
  authority and windows usable. A local quit vote currently proceeds
  immediately to teardown. A session prepare vote cannot use that path.
- `dispd` already owns the trusted indication and input reset. The
  existing console dialogue, account checks, session probes and
  administrative ticket validation remain authoritative. F6 cannot
  simply become another ordinary console attachment.
- The terminal job protocol in `consoled/src/session.rs` currently
  operates on a console with a screen ticket and a display endpoint.
  Extract the shared operations or provide a backend for window
  presentation. Keep screen attach, login, marks and real display
  borrowing outside Suzuri. Use the same job and input rules.
- `sumi-window` has one surface reader and explicit frame leases.
  TCC, musl and the Sumi Rust build already have test boots. Check
  actual calling conventions and library visibility before choosing
  the C bridge build. Test the short table across a real C boundary.

## A. Session transactions

1. [x] In `user-std/appd/src` add host tests for two participants,
   pending saves, cancellation after one ready vote, a departing
   participant, a duplicate answer, a stale attempt and a missing
   process. Bind the attempt to the current session, stamp and
   instance. Gate launches during prepare. Test wait, explicit force,
   commit once, lock and loss of the coordinator.
2. [x] In `user-std/sumi-app/src` implement separate prepare, abort and
   commit delivery for delegates and explicit loops. Keep outstanding
   votes correlated. Verify cancellation clears pending work, readiness
   survives only while data is frozen, and commit skips a second vote.
   Include windowless participants and a last-window background choice.
3. [x] Add bounded, versioned, per-user checkpoint records with corruption,
   wrong-user, duplicate, stale installation, missing authority and
   crash-loop tests. Keep terminal commands and raw handles unrepresentable.
   Integrate the atomic save with private broker storage and test a reboot.
4. [x] Connect the coordinator through private issuer and instance channels
   in `crates/sumi-proto/src/app` and `appd/src/driver`. Verify two
   independently running clients, one deferred save, abort and a new
   attempt. Exercise force with a blocked client on the isolated image.

### A1 evidence

The coordinator takes a bounded snapshot of live instances. A pending
activation must finish before the instance receives its one prepare
message. A waiting save can resolve once. Abort and lock invalidate
the attempt. Commit cancels outstanding work and seals admission.
A disappearing participant leaves the snapshot. Only the issuer can
decide to force a blocked transaction. Protocol checks reject aliases,
wrong sessions, unknown steps, extra bytes and handles.

The focused run passed 103 protocol and 41 broker tests, lint, both
Sumi builds and the desktop-off guest. The transaction model is live
in the session library. Connecting private transport and participants
is A4.

### A2 evidence

The delegate and explicit loop receive a correlated termination token.
Prepare holds queued source events after an Allow vote. Abort restores
delivery and calls termination_cancelled. Commit closes surviving windows
without asking for a second vote. A last-window opt-in requires the
broker to confirm the same instance's live tray key, declared background
lifecycle and handlers for Reopen and Quit. Loss of the registration
resumes ordinary quit on the next poll.

The focused run passed 101 host tests, strict lint and both builds.
The 1280 × 800 guest and reboot passed. Meter tried an absent key,
verified its own key and completed Reopen and Quit through a replacement
tray host. The last-window transition and prepared-window cancellation
are covered on the host. A4 must verify the live multi-client transaction.

### A3 evidence

A bounded per-user reopen checkpoint stores up to 32 placement records
and optional document identities. The broker checks a digest, format,
user, installation, manifest and code, declines stale authority and
respects explicit opens. It writes the attempt before returning a record
and suppresses a third consecutive unsuccessful restore. A successful
stability report must match the exact outstanding attempt.

The focused run passed 105 tests, strict lint and both builds. A second
1280 × 800 boot recovered the verified Snow checkpoint on Kura, rejected
changed code and missing authority, matched desktop two and rejected
a duplicate stability report. This verifies recovery of the record.
Choosing the preference and actually reopening the session belong to D3.

### A4 evidence

The login coordinator has a separate authenticated endpoint. A caller
that can launch applications has no right to commit or force a logout.
The broker sends prepare over the application channel, reports changes
to the blocker list and revokes admission before terminal callbacks.
Force has a single 500 ms grace period for the entire job set.

The 1280 × 800 guest passed including reboot. Two separate clients
kept their windows through abort. An early commit and stale force
were refused. A new shutdown saved the deferred revision before both
clients terminated. In a separate login the blocked writer was drained
after explicit force. The focused run passed 106 host tests, strict
lint and release builds with and without desktop fixtures. The isolated
image left 91,649 root frames. Reprice before enlarging the image.

## B. Basic Suzuri

1. [x] Build a regular `user-std/suzuri` client. Test grid sizing, damage,
   selection, scrollback bounds and terminal rendering with `sumi-term`
   and the shared console jobs. Cover raw mode, cooked input, committed
   text, Ctrl+C and resize without double delivery.
2. [x] Run one real Fude job in each of two windows. Keep foreground
   and background input separate. Test paste, close, child exit, and
   return of all stream and job resources. Measure both resolutions.
3. [x] Add bounded pixel loans. Exercise a drawing client, resize,
   centre and scale, malformed dimensions, lost borrower and escape
   from a hung job. Verify a second window keeps rendering.
4. [x] Route Super+Enter and the Sumi menu to the verified terminal.
   Distinguish application search and deliberate typed commands.
   Check the terminal's file view and the startup handles of children.

### B1 evidence

The Suzuri library uses the console grid, history budget, glyphs,
line discipline and job routing. Seven tests cover reflow, stable
size notifications, scrollback, concealed and wide cells, bracketed
paste, foreground interruption, raw and cooked input and damage across
rotating leases. An idle callback originally caused the cursor cell to
be painted on every frame. The bounded terminal now distinguishes
mutations and expiring synchronised updates from idle callbacks.

A new negotiated input event keeps edits and control keys from the
same batch in order. Other clients retain their original event stream.
The focused run passed 423 host tests including protocol and budget
checks. The large guest and reboot passed with the existing clients.
Lazy glyph rendering allowed a 384-page reduction to windowd's service
allocation. The measured high was 9,175 of 11,576 pages. The image
floor for the capacity test drops by the same 384 pages to 91,264.
The 16,384-page reserve is unchanged. The application executable and
the real shell are B2.

### B2a evidence

Moved the existing tty server into the consoled library. Physical
display attachment, login handover, screen tickets and the log stay
in the console binary. The window host can create a session and front
job with the same connection slots, streams, mode changes, interruption
and output draining. Both release builds, the console-only control
and desktop fault boots passed. The desktop baseline now checks the
same image floor as the B1 capacity test. The fault boot reported
91,647 frames at startup.

### B2b evidence

The terminal image runs the production window server. Its isolated
issuer stages the Suzuri App Bundle from boot files, pins code before
each launch and uses the ordinary application connection. Each instance
has its own private home, a read-only settings directory containing
the machine name and a shell job without APP. Neither Fude nor a child
gets a surface or a connection to the issuer. The fixture controls the
two launches and clipboard checks. This is separate from system login.

Both sizes passed with two Fude sessions. The first wrote a file, ran
a foreground sleep, interrupted it with Ctrl+C and resumed. A real mouse
selection and Super+C offered text. Super+V delivered that selection to
the second job with both replay attempts refused. The second wrote the
expected bytes, snapped left, ran another command and exited. The first
retained focus and working state after return. Closing it through the
window menu drained the job. Both releases checked zero processes,
threads, frames and kernel bytes. F12 and F1 recovered.

The 1280 × 800 and 1920 × 1200 runs sampled 2,720 and 2,956 pages
respectively for the resized second job. The smaller first image used
2,193 pages at launch. The terminal image reassigns the old controller
and issuer caps to appd and its descendants. The five console slots
and 16,384-frame margin remain intact. The original walkthrough and
reboot passed after the tty extraction. The focused run passed 508
host tests, strict lint and both builds.

### B3 evidence

The foreground job now borrows a pair of bounded pixel buffers inside
Suzuri. An acknowledgement follows presentation of the corresponding
frame. Suzuri keeps its grid, handles seat changes and can recover with
Super+Backspace. The host checks dimensions and scales indexed or XRGB
pixels. A single released window buffer is sufficient for Suzuri's
serial renderer. The original two-buffer run lost a terminal during
the large resize. Serial reuse saved about 310 pages per new terminal.

Both terminal boots passed with the single buffer. The checks sampled
centred pixels before and after a snap, switched to F1 and back and
observed loss and recovery. A second loan stalled. The other terminal
ran a command while it was stalled. Reclaim restored text and both jobs
drained. The higher resolution sampled 3,192 pages for the second job.
The focused run passed 430 tests, lint and both builds.

### B4 evidence

Super+Enter and New Terminal in the Sumi menu use separate stamped
component channels. Only the launcher may propose a line. Tab switches
between application search and an empty draft. The broker pins the
system installation and sends the draft once to the Fude editor.
The draft is limited to 128 printable ASCII bytes. It is never a
startup command or environment entry. A second Enter in Fude submits it.

Both terminal boots passed. Each launched two shell component jobs,
opened a terminal by shortcut, checked a child could read the machine
name and could neither edit it nor see broker handles or service paths,
opened another via the menu, and checked a draft created no file until
confirmed. The test broker uses its private display endpoint for the
panel clock. Neither component has a filesystem view. The image had at
least 91,432 root frames. Reviewed the menu, launcher and prompt captures.
621 focused tests passed across the user programs, xtask and Fude.
Clippy and both Sumi builds passed. The isolated issuer drives this
sequence. Authenticated startup and ordinary catalogue routing remain
C3 and D3.

## C. Direct execution and C

1. [x] Issue a fresh admission per graphical child through the existing
   authenticated broker. Check two siblings, stale channels, executable
   replacement and propagation through the actual Fude spawn path.
   Test authorised console targeting and locked-session refusal.
2. [x] Add the minimal C interface, headers and Hello source. Test
   version, short table, missing callbacks, commit, event polling,
   shutdown, disconnect and duplicate release. Build with TCC and
   execute in Suzuri. Compare Rust delegate and explicit traces.
3. [x] Run program discovery and deliberate launches through the
   session broker. Ensure a direct program cannot impersonate an installed
   bundle, inherit the issuer or request a protected screen.

### C1 evidence

Fude passes each unnarrowed child a new request channel, reports the
spawned PID to the authorised broker and transfers a wait-only process
handle. A plain command needs no graphical round trip. The one-shot
request must come from the right PID, user and application job. Windowd
permits distinct direct siblings in an ordinary job and refuses scope
upgrades on these leases. The broker drops the lease on exit. A lock
invalidates unredeemed grants, including after unlock.

Both guest sizes passed. The child started in Suzuri, verified its
private handles, rejected a second window request and survived replacement
of the executable after launch. A separate Fude pipeline in an explicitly
authorised job opened two simultaneous sibling windows. Closing one left
the other live, and both closed cleanly. The issuer checked an absent
approval and refused a locked desktop. This boot supplies the console
approval in the test coordinator. Actual consent from a logged-in user
on F1–F5 belongs to D. The 512 MiB profile still admits two ordinary
window families total, including Suzuri. The focused run passed 827
tests, Clippy and both Sumi builds.

### C2 evidence

The [C interface](../specs/2026-12-15-sumi-phase9_9-c-window-abi.md)
shares the Rust dispatcher and transport. The runtime exposes one
versioned entry in both libc and the static start file. Direct launch
uses the same one-shot admission. Both terminal boots compiled Hello,
the C check and its static build using TCC in Fude. Rust and C delegate
and explicit-loop clients matched all ten traced events. The checks
include a partial callback slot, unsupported versions, missing callbacks,
duplicate frame release, stale commit, deferred close, re-entry and
disconnect during an open window. The test broker's compiler view
includes the read-only system image. The panel and launcher get neither
the compiler view nor the display consent endpoint.

The two terminal runs completed in about 66 seconds each. Host checks
passed 365 tests, Clippy, C syntax checks and both release builds. The
first full run caught a stale list of broker paths. All 83 configuration
tests passed after checking the exact terminal image view. A complete
rerun is tracked separately.

### C3 evidence

Both 512 MiB terminal boots selected Suzuri via Programs by searching
for `suz`. The selection uses the same authenticated route as the
shortcut and menu, checks the current catalogue and pins the system
record. A home-only issuer cannot supply this role. A direct executable
was refused panel and background roles and title and geometry queries.
Both resolutions passed in 68 seconds each. Host checks passed 366
tests, Clippy and both release builds. The session issuer remains on
the disposable image pending the login and storage work below.

## D. Login and protected presentation

1. [x] Model the startup modes and transitions in `sumi-config`,
   `dispd` and the supervisor. Retain console fallback and honest
   boot progress. Test Esc, failed registration, timeout, restart,
   first F6 and desktop off. Compare mockups 01–05 and 13.
2. [x] Extend the trusted display and `logind` protocol for the greeter,
   password verification, retry, lock, unlock, account recheck and
   logout. Use a disposable account. Verify hidden keys, no clipboard
   or observation, no secret logging, stale token rejection, device
   loss and seat switches. Verify administrative prompts and recovery.
3. [ ] Start the broker and shell for the authenticated job. Check
   all startup grants, per-user settings, background review, transient
   actions, command permissions, protected target selection and teardown.
   Verify user isolation and job drain across two logins and a reboot.
4. [ ] Connect the remaining exchange paths from 9.7. Exercise live
   cross-application offers, primary selection, drag cancellation,
   source and target death, protected UI and revocation. Test installed
   and dynamic code, directory watches, overflow, the two broad views
   and recovery only against their verified storage prerequisites.

### D1a evidence

The full regression on the C2 snapshot passed in 662.1 seconds with
four jobs. Both terminal boots now wait for the display manager's
private one-shot F6 message before starting windowd and appd. Registration
completed 14 and 17 ms after that request. The console-only control
also passed. The configuration and display/login runs passed 172 tests
including Esc, loss, timeout, cancellation and compositor replacement.
The display tests use a registered seat as the final gate. The login
configuration also requires a trusted greeter before exposing any
user content. Boot presentation and login integration follow separately.

### D1b evidence

`cargo xtask desktop --headless --login` assembles an isolated boot
with the production server, without a fixture issuer. The kernel and
display service use the same compiled ensō mask, wordmark, bar and hint
from mockup 01. The count covers successfully started direct services
once each. The progress sequence ends at supervised desktop registration.
The desktop keeps the log available via F12. An explicit
`--cmdline sumi.boot=log` selects early text output. The console and admin
screens from 02, 04, 05 and 13 remain on the existing renderers. Greeter
03, visual review and an actual in-guest Esc during startup are outstanding.

Boot and log mode both reached F6, F12 and F1. The HD terminal case
initially reported 91,248 available frames, 16 short of its floor.
The isolated windowd service allowance now uses 1,372 frames after
measured usage of 2,651 including the 2,250-page output at idle and
9,176 under load. Its cap fell by 256 to 11,320. Both retained families,
shell, all copy credits and the 16,384-frame margin for other jobs are
unchanged. The HD terminal, supervisor failure/retry and graphical boots
passed after the change, with 480 focused host tests and Clippy.

### D2a–b evidence

The protected form is painted by dispd after arming a fresh connection
to logind on the private marks endpoint. The login path reuses the
asynchronous account verifier and the session identity probe. A separate
job keeps all five reserved console slots free. The first accepted
login and every unlock must pass a UID recheck. The username is fixed
on lock. A lost display connection tears down the graphical job.

Both resolutions passed an incorrect password, retry delay, a partially
typed password followed by F1 and F6, successful login, Ctrl+Alt+L,
unlock, Ctrl+Alt+Q with Enter confirmation, F12 and F1. The monitor
suppresses individual credential keystrokes and timeout formatting.
Visual inspection caught a missing compound path in the ensō. The
rasteriser now preserves all 163 strokes using nonzero winding and
checks the mask's coverage. Host checks passed 428 tests. The form
follows 03 with the existing trusted monospace renderer and the login
indicator. Pre-login shutdown remains unavailable. This check reaches
the authenticated seat with no user clients. Authority over running
applications, protected administration on F6 and job cleanup under
load are separate integration checks below.

### D3a evidence

On the isolated graphical image, init derives a fresh broker view after
the display server has registered. A private endpoint keeps those names
out of the login service's own namespace and allows the five console
jobs to start independently. On authenticated handoff appd launches the
panel, tray, switcher and launcher in separate jobs with separate roles.
Lock and unlock now wait for a broker acknowledgement. The image carries
Suzuri.app in the immutable boot tree. Launch from that bundle is next.

Both graphical boot sizes passed including a pixel check of the panel,
authentication, lock, resume and logout. The focused run passed 457
host tests, Clippy and both release configurations.

### D3b evidence

The authenticated desktop resolves Suzuri.app from /boot/applications.
Bootfs provides an immutable, frozen GetVmo copy. Check execute rights,
manifest and code before installing and before each launch. Writable
bundle roots retain the separate mandatory snapshot path. The panel and
launcher routes only start an exact system installation. Fude receives
the account environment and ordinary directories without /boot, /admin
or /dev. Each terminal has a separate shell endpoint and clipboard
connection. The driver consumes physical input evidence on the live
window lease. Lock cancels pending requests and suspends child admission.

Both graphical sizes passed Super+Enter, a command in Fude, mouse
selection, copy, launcher search for Suzuri, opening a second job,
paste and execution, shell exit and a fresh launch from the panel.
All eight pasted cells match the original rendered text. The guest then
locked and resumed with windows open. The focused run passed 479 tests,
strict lint and both builds. Login-coordinated application voting and
multi-user cleanup are subsequent checks.

### D3c evidence

The authenticated owner now coordinates logout over a separate private
channel. Only a current, unanimous prepare can trigger an ordinary
commit. With blockers still outstanding after two seconds, the trusted
display offers cancellation or a separate painted force confirmation.
A timeout cannot make that choice. Concurrent cancellation invalidates
an in-flight decision. The graphical session is counted in UID queries
and kept separate from the five per-user console slots.

Both guest sizes passed the complete login and three launches. With two
terminals open, each reached the ready and completed logout messages
before returning to the greeter. The console control passed. Focused
checks passed 590 tests, both builds and lint with the existing protocol
exception. Host tests cover forced and cancelled decisions, including
input before paint, late replies and reused attempts. The guest force
and deferred save paths still use the isolated lifecycle clients.

### D3d evidence

The graphical profile accounts separately for the 6,984-page, 28 MiB
desktop subtree under logind. The aggregate cap changes only in this
profile. The original five slots, startup reservations, console caps and
16,384-frame root margin are unchanged. The owner polls job usage before
allowing a new login. No process, thread, frame or kernel byte may remain.

The two graphical sizes each started all five console shells as the same
UID while two windows were open. Both logged out and drained the subtree,
started a different user, required a clean background and empty paste,
compiled the C example from source in that user's home, mapped its window
as a direct client and closed it. Both sessions reached zero usage. The
first screen comparison included the old pointer. Checking the entire old
window against the desktop background avoids that false positive. Both
sizes now participate in the complete regression. The fault boot and
208 xtask tests passed, including a check on the assembled caps.

### D3e evidence

The session lookup now resolves the requester's application and UID in
the live graphical job using kernel process information. Only an open,
unlocked session can answer. A fresh nonzero display ticket on every
successful recheck routes the trusted prompt to F6. Off-seat, stale and
protected requests fail. The terminal view now includes /svc/accounts
and /svc/privilege. The shell components still have empty views.
Graphical administration requires a fresh decision for each action.

Both sizes passed an administrative process listing after unlock and
a second user's policy refusal. The capture shows the protected row and
the session, action and account in the prompt. The login protocol,
service and xtask checks passed 629 tests with both release builds and
the console-only control. Tests reject a reused pre-lock ticket and a
zero F6 ticket. The console protocol remains limited to 1 through 5.

### D4a evidence

Primary selection is opt-in. The broker reads a bounded per-user
.sumi-desktop setting at launch. Only the focused terminal can advertise
a selection. Middle click needs a fresh proof and fetches that exact
revision. The clipboard remains independent. Concealed cells stay out.

Both graphical sizes selected four glyphs and pasted them into another
terminal, then pasted the eight clipboard glyphs separately. Both passed
the two-user workflow. The first runs exposed a terminal exit after
unlock with only 144 session pages free. The shell now redraws into
one released buffer per surface and retires hidden chooser buffers.
The repeated 1280 run used 6,411 of 6,984 frames at lock and completed
the administrative command after unlock. The cap remains unchanged.

### Regression follow-up after D3e

The console login image fell to 91,967 frames with a 92,000 floor.
Optimizing the three shared login services for size brought it back to
92,123. Both console login boots passed with the original limits.

The animated loan check sampled the top and bottom of two successive
frames during a QEMU screen dump. The sample mode now completes four
animated frames, waits for presentation, then continues presenting the
known fourth pattern. Check its exact origin, interior, final pixel and
borders before and after resize. Both terminal boots passed. This checks
a stable complete image. It makes no claim of tear-free scanout.

### Fault boot synchronization

The concurrent run exposed a race in the disposable controller. A
short-lived broker reservation could turn the first-frame kill case
into the resize case. Require a mapped sibling from the same controller
for the resize case. Also wait for the broker's startup checks to
finish before driving the separate crash sequence. The isolated fault
boot passed, including both kill barriers, stalled input, restart,
give-up and return to the console. The previous full run remains a
failed run until a repeat passes.

### D4b evidence

The issuer takes one text offer on a real left press in a selection.
Only windowd knows the pointer position. It checks the source grab,
focus, seat, hit on release and original destination again at delivery.
Hover sends a preview flag only. Escape, expiry, source or target loss,
and protected input invalidate the transfer. Suzuri uses its normal
paste checks. This route implements copy between terminals. It does
not offer file moves, rich formats or deletion.

Both graphical sizes verified the preview border, exact unchanged prompt
during hover and after Escape, and the eight delivered glyphs on a
second drag. The two-user check now parks the pointer and compares the
entire desktop above the panel. Host checks include either participant
exiting between release and fetch, wrong launches, replay and expiry.
760 focused tests passed, including xtask and the protocol tests.

At 1920×1200 a half-screen terminal previously exited during resize.
The new check requires the actual 952×1138 commit and keeps it alive
through unlock. The desktop used 7,294 pages at lock. The old 6,984
cap double-counted pixel loan buffers, which dispd creates with
vmo_create_charged against the borrower. In the authenticated profile
only, 3,072 pages move from dispd to the desktop, now 16,384 and
10,056 respectively. Six 2,194-page console screens plus 1,792 overhead
fit. Startup reserves, five console caps and the 16,384-page margin
are unchanged. Both sizes passed including F12 and full job drain.

### D5a evidence

Only the private logind connection may ask init for a desktop view.
It names the verified UID alongside the session number. Only init can
ask the Kura storage publisher for that user's directory. The private
desktop/state service volume has a root-owned parent. Each leaf is
0700 and owned by its UID. UIDs are never reissued by accountd.
The leaf goes straight to nsd and appears at /var/private/appd only
in the broker's view. The broker fails closed on state or registry
errors. It can still start a fresh terminal from verified boot code.
The startup node, parent and sibling leaves never reach user jobs.

The 43 Kura service tests include writing two policies, denial between
users, persistence after remount and refusal of an unexpected mode.
The protocol rejects mismatched operations and sizes. The graphical HD
boot opened the two distinct user stores, ran both sessions and drained
them. No installed-code or dynamic loading path is enabled by this.

### D5b evidence

On committed logout with `reopen=on` in `~/.sumi-desktop`, the broker
records up to two authenticated Suzuri roles and their placements.
The store never contains terminal output, shell input or a child command.
On restart it rechecks the current setting, identity, code and registry,
charges the restore attempt durably, and binds placement before Hello.
The restore activation carries a one-use reader for that role. A successful
reply from the mapped application settles the attempt.

Both graphical sizes rebooted on the original Kura disk. The test compares
the fresh Fude prompt pixels of both restored windows with the originals
and checks that their command lines are empty. Turning off reopen and
logging in again starts neither. The four-job regression passed in 725.5 s.
The independent HD run exposed early typing after unlock. Both sizes passed
again after requiring a desktop presentation and terminal redraw first.
The resize fault fixture now locates the mapped sibling across independent
application connections. Both resize boots and the fault boot passed.

### D6 evidence

Ctrl+Alt+G on an unlocked desktop opens a display-owned choice.
1 through 5 choose a console of the same account. 0 removes the link
and Escape cancels. No key is accepted before paint. The display checks
the current user and supplies its screen ticket. Logind checks the
ticket, account, live session, shell process and app before issuing a
fresh pair of endpoints. Each new grant replaces the previous listener.
Lock drops the listener, its pending offers and the associated window
leases. Unlock never renews it. A console with no broker still runs
ordinary commands. No child gets the privileged shell endpoint.

Both login boots tested a missing console, a same-user console compiling
Hello with TCC, no window before approval, the 400×200 window after
approval, removal, replacement, lock and an unsuccessful relaunch after
unlock. Console exit and desktop job drain completed. The display tests
also exercise another user, stale replies and input before paint.

### D7 evidence

At login appd reads at most 1,025 bytes of `~/.sumi-appearance`.
The same parser as the drawing API validates the complete file before
passing settings to the four shell roles. They have no home directory
handle. Only the authenticated owner of the panel lease can publish the
same settings to the compositor. Removing the panel clears its palette.
Missing, invalid or oversized settings select the system defaults.
The protected login and administrator interface keep their own style.

Both sizes compared the seal pixels before logout, after reboot with a
custom value and after a malformed preference on the next login. The
compositor tests cover a pending frame during theme change, stale and
repeated updates and restoring the system appearance on lease loss.
This is a login snapshot. Live file notifications need storage watches.

### D8 evidence

Each verified Suzuri launch gives its immediate Fude process a separate
application command channel. The broker binds the first caller stamp to
that terminal's app and account and checks subsequent PID, monotonic
serial, session and lock state. Only the authenticated system terminal
can launch this way. The broker rechecks the installation and executable
and supplies no command text. Shell commands cannot impersonate the
login controller, install a desktop component, transfer handles or
approve requests. Queued work at unlock loses its channel. Each launch
has one tracked reply and a failed client cannot take down its siblings.

Both graphical sizes used the unprivileged guest's Fude shell to list
instances, inspect permissions and run Suzuri by name. The second job
exited and the first prompt then compiled and ran C Hello. The initial
instance was foreground and ready, its optional permission sets empty.
The current system bundle exports no application actions. Other I2
actions, resets, activation and quit remain on the separate test issuer.

### D9 evidence

Physical Escape must reach F12 even if registration wins the race with
the queued key. Accept it during boot and at the initial empty greeter.
After typing begins, Escape clears the form. It cannot change the active
screen with a partially entered password. Both reboot cases press Escape
at the service start request, wait for the display to select the log and
return to a freshly painted greeter with Ctrl+Alt+F6.

Compared the boot, log, greeter, console and admin paths with references
01–05 and 13. The live greeter uses the enso, credentials panel, console
hint and protected bottom row. It does not expose a shutdown control or
mirror the mockup's sample date. F12 and F1–F5 retain their actual log
and console renderers. The administrator prompt keeps its separate owner
and never uses application-drawn password fields. Visual differences are
recorded independently of the protected input checks.

## E. Integration and rollback

1. [x] Validate five console starts under graphical load and F12 recovery.
   Repeat the complete login, Suzuri, compiler and logout workflow.
   Run host checks, Clippy, release builds and `cargo xtask test --jobs 4`.
   Inspect captures, grants, reservations and failure logs.
2. [x] Check the actual integration branch before enabling normal startup.
   Require Kura sealed views, executable snapshots, raw-device isolation
   and rescue checks. Keep fixtures and temporary grants off that image.
   Update invariants, the master ledger and outstanding release checks.

### Integration status

The authenticated boot is an independent acceptance image. Normal boot
remains console-only. Main at 7d689898 does not contain the new system
image, sealed runtime, exclusive raw-device views or installed application
snapshots. The active storage branch has those changes in progress. This
branch has not imported its separate R81–R95 migration. A storage merge
will change the executable roots, supervision, quotas and image builder.
Before release, rerun confinement for every snapshot and slice operation
on all directory backends. Verify the `/applications` install roots,
dynamic loader closure, broad views, directory watch overflow and rescue.

Only the verified system terminal is available at authenticated login.
The test issuers for background applications, optional grants, exported
actions, semantic inspection, capture and automation remain isolated.
End-user selection and revocation for those extensions still require
a complete user-facing path. No supported bundled app is entitled to
capture, global inspection or background execution. Do not mark the
joint extension scenarios complete or grant these rights to Suzuri.
Live session transfer is text-only. Checkpoint restore has no document
authority and no access to the previous shell job.

The four-job regression on the D7 code passed in 740.3 s including
522.7 s of boots. D8 and D9 both passed the two authenticated boots.
Focused checks covered 659 host and runner tests, Clippy and both Sumi
build configurations. The complete suite will repeat after 9.10 changes.

On failure disable new graphical admission and end the affected job.
Revoke approvals and display leases before returning to a known console.
Keep valid private state and previous checkpoints. Preserve the existing
console-only boot and all original tests.
