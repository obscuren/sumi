# Phase 9.5 — Detailed implementation plan

15 December 2026 · [Design](../specs/2026-12-15-sumi-phase9_5-bundles-launch-permissions-design.md) · [Master plan](2026-12-14-sumi-phase9-desktop-master.md)

## Review of the integration tree

* The Phase 9 worktree starts at `7d689898`, Kura stage 3. File snapshots
  already exist in `user-std/kurafsd/src/conn.rs` and
  `user/sumi-rt/src/file.rs`. Kura formats an applications volume but
  this configuration publishes only home, etc and var. The private storage
  protocol is already used by accountd. Check its recovery and quota
  semantics before adding a service. Do not store authority in the user's
  writable files.
* The in-progress storage work on the separate `phase10-stage4` branch
  includes R81, frozen versions and the sealed system volume. It changes
  startup, image layout, service configurations and the loader integration.
  Those changes have not landed on main. Keep the two checkouts independent.
  Recheck the integrated paths, library versions, administrative nodes,
  driver isolation and system budget before enabling installed apps.
* The Sumi Rust overlay's `Command::spawn` looks up the program and then
  asks for its executable object. Hashing a path in appd before calling
  that method cannot bind the bytes being executed. Retain the approved
  frozen handle through spawn. Account for the interpreter and loader too.
* `windowd/src/program/hub.rs` is currently gated by the desktop test
  feature. Extract admission and stamp checks into a reusable service
  path. Keep synthetic keys, diagnostic launch modes and fault controls
  confined to the existing test harness. No public client gets the test
  controller leaf. The two-job desktop bound includes multiple channels
  and a shared candidate pool. Price each additional endpoint, job,
  snapshot and retained file before adding it. Preserve all five consoles,
  the protected row and the log screen.
* Existing `sumi-app` dispatch covers focus, configure, close and quit.
  Its ready notification alone cannot register an instance. Add an
  authenticated protocol around it. Preserve the explicit loop and delegate
  traces. The approval of 9.1 and 9.1a remains authoritative. No extra
  product decisions are required for these steps.

## Review decisions at 16ce32b5

The 9.4 pressure cap is an aggregate ceiling. Sharing the controller job
with an unaccounted full installation scan could strand a second launch.
Use a bounded scan, account for the snapshot before admission and keep
service policy outside application jobs. A bundle ID is ambiguous even
between two directories of one origin. Never select by enumeration order.
Test nested path and allocation limits before trusting manifest input.

Use the current `sumi-elf` parser on approved object headers. The code
digest alone says nothing about runtime library resolution. The loader
test and narrowed namespace checks are both necessary. Keep direct
unbundled activation independent of installation discovery. Test service
death after transfer but before a mutating action's result.

## A. Manifest, catalogue and approved code

1. [x] Add host-tested `user-std/sumi-bundle` and conformance fixtures.
   Use bounded TOML and the portable BLAKE3 dependency already used by
   Kura. Parse the 9.1 sample. Refuse escaping paths, controls, excessive
   input, duplicate fields and incompatible versions. Distinguish invalid,
   unsupported essential and unsupported optional access.
2. [x] Implement catalogue refresh and exact association selection. Test
   colliding IDs from different origins, renamed copies, disappearance,
   removal, incomplete reads and refresh limits. A refresh must never
   activate code. Expose diagnostics without trusting manifest strings.
3. [x] Bind manifest review, versioned installation and immutable code
   inventory. Test stable ordering, swapped executable, replaced library,
   a changed explanation, a move with verified continuity and an unrelated
   replacement. Verify bounded memory use before reading inputs.
4. [x] Run host tests, Clippy, cross-build and fixture checks. Commit the
   catalogue and verification changes independently.

**A verification.** Eight host tests passed, including the approved
sample, changed code and libraries, collisions, refresh failure and
pre-read bounds. Clippy passed with warnings denied. The locked host
suite and pinned Sumi cross-build cover the shared implementation and
compile the directory and snapshot adapters. The installation registry
is in memory. Guest launch and durable policy remain B and C respectively.
The static path refuses an interpreter until sealed resolution is proven.

## B. Broker and instance lifecycle

1. [x] Add codecs to `crates/sumi-proto`, the service and tool under
   `user-std`, plus `sumi-app` registration and activation delivery. Test
   old versions, malformed messages, handle counts, wrong stamp, generation
   reuse and closure with unread messages. Reuse 9.4's grant checks.
2. [x] Test simultaneous cold opens, ready without windows, direct siblings
   in one shell job, documented multi-instance routing, default new, reopen,
   login, restore, action only, tray only, startup timeout and owner death.
   Track every accepted request to one outcome. Refuse queue overflow
   before consuming a caller's transfer. Never retry a mutation after
   dispatch. Exercise both entry points.
3. [x] Integrate session admission with job and namespace narrowing.
   Preserve stamp checks through spawn. Add the immutable executable path
   to the Sumi process overlay if existing handle APIs cannot supply it.
   Exercise independent app and helper failures. Check limits before and
   after in `xtask/src/desktop`. Commit with live evidence.

**B1 checkpoint.** The app protocol and session router have two wire tests
and seven broker tests. The ten existing dispatcher tests pass alongside
them. The application connection and the pinned-program extension build
with the updated Sumi standard library. The console-only control boot
passed. Registration over a real channel, replacement at spawn and job
cleanup still require guest evidence in B2.

**B2 checkpoint.** The 1280 × 800 desktop boot passed through console
return. The test issuer built a real Notes.app in a private directory on
the disposable RAM filesystem. After replacing the executable on disk,
both the delegate launch and explicit-loop login reached Ready on the
verified object. Each job received its specific request and one queued
Reopen, reported 50 resident frames at readiness and drained to zero.
Both were windowless. The fixture has no installed-app or login role.
The configuration and xtask suites passed 83 and 207 tests. The test
launcher and broker now share the previous 8,192-frame budget as two
independent limits of 6,400 and 1,792. Exercise window admission next.

**B3 checkpoint.** The broker can reserve one family per private
connection, bind the job and process stamp and release that family without
the test controller. The real window path now builds without test features.
Only test builds have the synthetic controller nodes, fault barriers and
keyboard controls. On a fresh desktop boot the new client created a
320 × 200 window and registered a buffer (117 resident frames). Login
remained windowless (51 frames). Both jobs fully drained. The desktop and
control boots passed. No visibility claim follows from a buffer registration
while F6 is inactive. The protocol suite passed 85 tests. Focused host
Clippy passed for the desktop crates. Protocol Clippy required allowing
the existing manual-is-multiple-of warning at privilege.rs line 213.
The current boot issuer ends after the test. The durable session dispatch
loop and failure cleanup are the next step.

**B4 checkpoint.** An inherited issuer and applications directory start
the broker for one session. The driver binds its issuer's kernel stamp,
waits for activation messages, process death and the nearest deadline on
a shared port and retires outstanding jobs on issuer loss. Only the test
image can supply a synthetic session. The guest exercised the same driver
on a private channel, rejected a missing app and routed two opens to the
same verified instance. The full desktop run passed. The previous fault
run exercised B3 with the additional issuer wire format. Both builds of
the new driver compiled without warnings. Host checks passed 87 protocol,
nine session and ten dispatcher tests. The issuer is private. The public
app tool and action path remain E, and login integration remains 9.9.
The single approved test root and in-memory records are insufficient for
shipped installations. Direct siblings and multi-instance routing have
host coverage only. No privileges or persistent state ship at this point.

## C. Quiet consent

1. [x] Test grants by user, verified code, operation, scope and instance.
   Cover combined first review, once, remembered approval, quiet denial,
   optional use, review coalescing, rate limits, superseded reviews,
   narrowed rights and changed code. Retain no approval on failed save.
2. [x] Integrate `dispd` exclusive consent and a dedicated private
   broker endpoint. Check keyboard, click, stale reply, disconnect, overlay
   exclusion, no global shortcut or observer traffic, seat change and
   fresh focus. No approval through the composited framebuffer.
3. [x] Use service-owned Kura storage. Exercise corrupt state, sync failure,
   restart, review, reset and immediate revocation while clients are alive.
   Demonstrate no prompt for ordinary launch and only one for an approved
   overlay across two launches. Commit with two-boot evidence.

**C1 checkpoint.** Nine policy tests cover grouped consent, coalescing,
first-use review, denial, failed writes, rate limiting, target narrowing,
updates, caller ceilings and stale replies. The full broker and dispatcher
suites passed 18 and ten tests, respectively, with host Clippy and the
Sumi cross-build. These checks cover decision logic only. Enforcement,
trusted rendering and persistence still need guest verification.

**C2 checkpoint.** The 1280 × 800 desktop boot passed in 74 seconds
of guest time, including the original one-frame idle assertion. The
protected display handled keyboard denial, a click on Allow once and
cancellation on console switch. The saved consent.png shows the system
description, separate app explanation and trusted row. Host tests check
stale and held controls, loss of display and input, connection authority,
pitch padding and outputs too small for the approval. The display and
broker suites passed 59 and 18 tests. The trigger and expected answers
exist only in the isolated boot. This proves display ownership and
routing. C3 must still demonstrate actual grant enforcement, persistence
and revocation for the verified code.

**C3a checkpoint.** The private policy file stores one issuer, installation
records and supported approvals and denials in a single versioned image.
Four additional tests exercise corrupt, truncated, cross-user and orphan
records, duplicate identities and atomic file replacement. These passed
alongside the previous 18 broker tests and Clippy. The Sumi cross-build
passed. Kura sync and restart evidence follows separately.

**C3b–c checkpoint.** The broker binds initial access before the client
can issue Hello. The compositor acknowledges reductions after applying
them and refuses attempts to widen them. The 1280×800 desktop test exercised
denial, a one-time grant and seat cancellation in the trusted display.
It then launched a verified Snow.app twice in separate broker sessions.
One remembered decision enabled geometry and overlay while title and
background requests were refused. A second QEMU process recovered the
policy from the same Kura disk, checked the pinned code and manifest,
and rejected a different code digest. The test uses an isolated UID zero
issuer. User login integration belongs to 9.9. Host suites passed 23 broker
and ten dispatcher tests, Clippy and both Sumi builds.

**C3d checkpoint.** The private issuer lists persisted and live rights.
Reset requires the current installation and code. The second boot checked
the list, refused a mismatched reset, revoked geometry and queried the
same running client again. The client could still position its overlay
but could no longer read geometry. The test forbids a repeat prompt.
The 1280×800 desktop and control boots, 90 protocol tests, 24 broker tests,
ten dispatcher tests, scoped Clippy and both Sumi builds passed.
The user-facing command belongs with the rest of the app tool in E.

4. [x] Allow optional operations on a current, single-use gesture and
   refuse stale or undeclared requests. Verify with a mapped app.

**C4 checkpoint.** A mapped Map.app uses the public asynchronous
`Connection::request_access` API. A physical key produced a one-use
gesture. An undeclared overlay request failed without a prompt, geometry
was approved once and a replay failed. Titles remained unavailable.
The compositor accepts confirmation only for the matching private lease
and the exact consumed request. Ordinary scope packets can still only
narrow. The 1280×800 desktop including reboot and the control boot passed,
with 91 wire tests, 24 broker tests, ten dispatcher tests, scoped Clippy
and Sumi desktop and production builds.

## D. Files and execution isolation

1. [x] Verify stage 4 dependencies against the actual integration tree.
   Check `/applications`, user roots, service storage, sealed libraries,
   delayed loads and the device allowlist. Reject new code between approval
   and use. No new service may inherit all of `/dev`.
2. [ ] Test restricted startup inventory, private state, isolated scratch,
   selected connections, inaccessible siblings, bounded directory views,
   inherited shell restrictions and attempts to widen authority via IPC.
   Check explicit home and traditional access separately.
3. [x] Implement the trusted test picker and atomic Save As transaction.
   Cover cancellation, destination changes, denied overwrite, partial write,
   restart and selection replacement. Test the F6 launch with a real
   document selected by the user. Commit the file and isolation evidence.

**D1 review at 1ef06b8f.** Main remains at 7d689898. Kura stage 4 on
the separate branch at 38d6bdbe contains the startup wait and device
allowlist, sealed system tree and versioned file objects. The current
stage 3 service publishes home, etc and var. The private Kura volume
works across a cold boot. This tree cannot yet promise sealed delayed
library lookup or a system applications root. Withhold dynamic SABs,
normal-image activation and broad views until the integrated tests pass.
The isolated broker has no device paths. Existing stage 3 supervisors
still need the stage 4 startup wait before device paths can be narrowed.

A writable directory would also enable a new executable snapshot.
The new connection restriction covers a fresh connection and all
subsequent opens below it, including empty paths. Both Kura and RAM
services refuse code extraction. Read-only connections additionally deny
mutation and write opens before any side effect. Only transfer a freshly
restricted connection after acknowledgement. Recheck these guards on
stage 4's GetSlice dispatch when reconciling the two branches.

The 1280×800 guest and cold reboot checked both storage services. Host
checks passed 94 protocol, 239 namespace, filesystem and configuration,
seven kurafsd and eight bundle tests. Clippy covered the protocol and
host test targets. The RAM server binary requires the x86-64 Sumi build.
Both cross-builds and the control boot passed.

**D2a checkpoint.** Each new installation is recorded before its private
state is exposed. The broker derives an empty namespace with data-only
`/data`, fresh data-only `/tmp` and optional read-only `/resources`.
Resources are untrusted data. A change to a resource cannot supply an
executable object. Scratch cleanup is bounded to prevent an untrusted
directory tree blocking the session. A pathological tree may leave an
unmounted private directory until the RAM server exits.

The 1280×800 guest and reboot checked missing ambient paths, read-only
resources, fresh scratch, per-app markers and persisted Snow state.
The D1 suites, broker and dispatcher tests and both cross-builds passed.
Whole-home and traditional requests remain unavailable until the issuer
can provide the actual user ceiling. No broker service account is a
substitute for a user file grant.

**D3 checkpoint.** The disposable issuer presented two already-open
documents through a protected picker. Cancel sent nothing. The second
choice launched Notes.app with a read-only document, no parent and no
blank document. Both picker and broker check the connection. A named
selection is not retained across a server restart. The guest checked
incomplete staging, creation, cancelled overwrite, a competing writer and
confirmed replacement. Kura compares identity, time and original contents
and renames in the same service turn. Lost commit replies are uncertain.
The bounded transaction supports prior and new contents up to 30 KiB each.
Unsupported servers receive no fallback rename. The test picker accepts
two unambiguous ASCII labels up to 56 bytes each. The 9.7 picker needs
full navigation, display metadata and a streaming design for larger saves.
The E3 restart test below checks a staged replacement.

The first build reused an earlier kurafsd binary and refused publication.
Rebuilding affected services and the storage library passed the complete
1280×800 guest and reboot. Host checks passed 96 protocol, 42 Kura tree,
60 display, 25 broker and ten dispatcher tests, scoped Clippy and both
Sumi builds.

## E. Typed actions and acceptance

1. [x] Bind discovery and invocation to explicit exports. Verify arguments,
   results, target and caller policies on both sides. Test unexported
   commands, ambiguous target, early exit, cancellation and uncertain
   completion. Keep I3 unadvertised.
2. [x] Exercise the `app` tool in Fude for running and background instances,
   activate, send and quit. Compare authorised and unauthorised callers.
   Preserve direct unbundled launches and the separate authorisation
   requirement for other consoles.
3. [x] Re-run the acceptance matrix, both desktop resolutions, fault boot,
   console controls, idle and pressure checks, focused Clippy, cross-build
   and `cargo xtask test --jobs 4`. Record reproducible evidence, measured
   headroom, integration limits and ledger entries. Commit the stage close.

**E1 checkpoint.** The private issuer exercised Meter.app in both desktop
boots. A cold typed call returned 42. A second call returned −14 from the
same instance. Only the registered, user-visible method appeared in discovery.
A private action, incorrect argument, unregistered action and stale session
were refused. The receiver refused its own invalid return type before
sending the correct one. A final quit completed. Both reboot checks passed.
The 1920×1200 run also includes cleanup of abandoned action-only launches.
Host checks passed 99 protocol, 29 broker and ten dispatcher tests including
ambiguous targeting, cancellation before dispatch and death after dispatch.
Both Sumi builds passed along with scoped Clippy. I3 remains unavailable.

**E2 checkpoint.** Fude provides the Sumi-only `app` builtin. Only a
shell started with the private `app-issuer` endpoint can issue commands.
The shell serializes exchanges and binds replies to the first broker stamp.
It passes no issuer handle on to executables. Typed input accepts booleans,
integers and strings. Use `str=42` to send the text 42. A file path cannot
stand in for a document. File results require a separate receiver. An
uncertain result is never retried. Examples for an authorised shell follow.

    app run Notes
    app list --running
    app actions Meter
    app send Meter double 21
    app activate Meter
    app permissions
    app reset Meter geometry
    app quit Meter

The 1280×800 guest and reboot passed. Two real Fude jobs ran with empty
file views under the same test UID. The unbound one refused enumeration.
The issuer saw the live background entry, discovered just the registered
action, got 42 and −14, activated, inspected, reset and quit. No console
login was granted this authority. The isolated test supervisor now has
/bin to start Fude, one extra process slot and five more threads under its
existing memory ceiling. An authenticated Suzuri shell receives its
connection in 9.9. The host Fude suite passed 172 tests.

## E3. Isolated integration result

The frozen E2 tree plus the Kura restart test passed `cargo xtask test --jobs 4`
in 540.8 seconds including 403.3 seconds of boots. Desktop 1280×800 took
85.1 seconds, desktop 1920×1200 took 103.8 seconds, faults 23.1 seconds
and desktop off 6.8 seconds. The frame samples peaked at 8792 for windowd,
14239 for dispd, 4666 for windowtest and 549 for appd. Minimum sampled
root headroom was 27997 frames. Samples do not bound shorter peaks.
The same-identity Fude denial and positive control passed at both sizes.
Kura's two-boot disk check staged a real Publish request against a private
file, restarted the service, then required PeerClosed on the old directory.
There is no retry by name. This tests the transaction boundary separately
from the protected picker. The desktop reboot recovered policy from disk.

Focused host checks passed 418 root and 283 userspace tests plus 83 in
the default windowd build. Both Sumi builds passed. Scoped desktop Clippy
passed. The host-only kurafsd binary emits 21 dead-code warnings for
guest-only service code. Its guest build and Kura tests passed.

Main remains at 7d689898. D2 is intentionally open for the two broad
file views, delayed code and stage 4 device isolation. Retest these after
storage integration with the authenticated issuer in 9.9. Keep ordinary
console access denied until explicit session authorisation. Release review
in 9.10 must keep any unproved paths unavailable. The 9.7 picker still
owns navigation and large transfers.

## Failure and rollback

Use disposable guest disks. Leave normal login and shipped image selection
unchanged. If storage, loader or consent cannot enforce a scope, disable
that specific path, record the missing evidence and continue independent
work. When a broker dies, cancel pending grants, close issued connections,
retire its test jobs and restore ordinary console control. Roll back service
wiring before removing clients or their protocol. Keep existing documents
and private state intact. No tests require manual intervention.
