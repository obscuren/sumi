# Phase 9.11 desktop verification, 16 December 2026

[Plan](2026-12-16-sumi-phase9-11-desktop-plan.md) ·
[Design](../specs/2026-12-16-sumi-phase9-11-desktop-design.md) ·
[Operator guide](../../desktop.md)

## Combined desktop checks on 17 December

The Phase 9.11 worktree advanced to main `5cc9875c`, including Kura
through `1ce004d4` and Stage 1 graphics through `43c35858`. The first
desktop fixes are in `8d4ea4dd`. These development checks used TCG,
four CPUs, one output at 1280×800 or 1920×1200 and disposable images. The log names
below are relative to the local `target/j911` directory. Run each
command with ARCH set to `aarch64` and `x86_64`.

```sh
cargo xtask applications-check --arch ARCH --gpu virtio
cargo xtask editor-check --arch ARCH --gpu virtio
cargo xtask desktop --arch ARCH --gpu virtio --login --headless --timeout 450
cargo xtask desktop --arch ARCH --gpu virtio --faults --headless --timeout 450
cargo test -p xtask --test cargo_sumi external_build_bundle_run -- --ignored
```

### C1 and the integrated baseline

Both live application commands used `-m 8G -smp 4`. The x86 and Arm
command builders use the same desktop memory setting. The explicit
512 MiB case and the small non-desktop default remain covered by
`memory_request_matches_machine_size`. The kernel accepts only usable
regions, checks the reserved map and touches a high frame. The PMM
tests include a large gap, partial words and reserved frames.

| Graphical login | Usable regions | Root job frames | Last lock frames | Text seats |
| --- | ---: | ---: | ---: | --- |
| Arm | 7 | 2,045,929 | 1,795 | 1–5 |
| x86 | 12 | 2,042,543 | 1,870 | 1–5 |

Both `login-{arm,x}.log` runs passed across two boots. Each guest
reported a high allocation and VirtIO block queue and headers above
4 GiB. Normal disk reads, writes and remounts worked. Region counts
depend on the boot map. The application and editor scripts now check
the frame floor, high memory and device evidence on every 8 GiB boot.
With VirtIO selected they require binding and import and reject
unplanned fallback. A replay test removes each piece of evidence.

Both `faults-{arm,x}.log` runs passed the reader timeout and service
failure paths. Both `tag-edit-{arm,x}.log` runs passed the two-boot
editor workflow. `sdk.log` passed the external Rust build, bundle and
run on both architectures. The host checks for the first increment
passed 977 tests with the external test run separately. Coverage
includes a saturated transient pool with shell reserve, grab cleanup,
queue recovery, pending accents at popup and Enter boundaries,
selection cleanup on lock and stale drag replies across retries.

### Admission, consent and documents following 6d04e1c2

The following checks combine host state-machine tests with real guest
workflows. The menu, device loss and access tests here qualify the
individual behaviours. J still requires a repeat on a frozen release
candidate.

**C2.** Both login fixtures reached five terminals with 20 handles,
1,584,000 pixels, 1,550 buffer pages and 310 copy pages. The mixed
workload above exercised refusal and readmission. In the editor runs
a terminal plus two views in one editor job reached three mapped roots,
12 handles, 1,036,800 pixels and 1,014 buffer pages. The sampled reply
queues were empty. Final drain reports showed zero roots, children,
mappings, handles, queued replies, retained pixels and buffer and copy
pages. The separate outbox regression fills all 12 slots and checks
ordered recovery. Fullscreen, hidden workspaces, overlapping roots,
owner loss and readmission run in windowd's management, family and
budget tests.

M4 covers scaled edge clamping and nested scrolling in Kami. At full
dialog capacity the compositor can still address the modal dialog and
the panel can acquire its reserved slot. M5 replaces the seat epoch
with and without an intervening disabled state. It checks stale keys,
parent death, outside clicks, a fresh click on the survivor and grab
cleanup. Kami checks reset and close on a held popup item. These
interruptions use host events. The guest editor checks dismissal over
a real toolbar and logout cancellation. A live protected prompt over
each menu type remains part of the J repeat.

**D1.** The seven-boot fixture checks two accounts and a real failed
Remember. Both normal desktop runs also logged optional geometry with
gesture replay refused, background discovery, grant recovery and
revocation of just one scope on a live overlay. The background policy
tests check quiet retries and rate limiting. The protected display
test starts with active automation, then requests consent. It checks
that competing clients cannot take over, stale presses and releases
cannot vote and input stays private through the replacement frame.
A separate Kami test revokes command access between opening a menu and
Enter or pointer release. It verifies there is no parent fallback.
The general installed application ceiling still covers only geometry,
desktop and overlay. D2 remains open.

**E1.** Installed Sketch and Paper negotiate rich and plain data.
The destination refuses a move, receives the same source again, then
publishes it. Another copy checks the source changed only after that
receipt. The guest also switches seats mid-drag. Broker tests disconnect
each endpoint after delivery, expire and replace offers, log out and
reject mismatched receipts. An accepted copy now clears silently.
Only a matching move publication produces a removal reply. The editor
uses explicit Fude handler selection and a per-user default. It checks
stale associations and a second account with no inherited handler.
Provider death during delivery is a host test.

**E2.** The console regression uses the same selected-file provider
as Edit without a graphical dependency. An occupied name conflicts,
a vanished folder denies publication and each choice is consumed once.
The successful private copy has a new identity and leaves the original
bytes intact. The fault provider distinguishes definite failure from a
lost reply. The appd and Kami tests cover coalesced cold open, identity
deduplication, two views sharing a dirty document, deferred quit,
cancelled votes and session abort. Both editor guests also verified
cold external open, Save As, logout cancellation and exact bytes after
remount. See `multi-edit-{arm,x}.log` and `frame-{arm,x}.log`.

### Window controls and Edit following 06e3edf0

The `frame-{arm,x}.log` editor runs passed with VirtIO at 1280×800.
The first launch mapped an 800×600 editor. Clicking maximise produced
1272×738 at serial 2 and restoring returned to 800×600 at serial 3.
The subsequent menu, clipboard and document steps still passed. Host
tests also check minimise, release outside the pressed button and
legacy clients without resize policy.

In `target/arm-boots/apps-18557` and `target/sumi/boots/apps-18587`,
compare `after-watch.png`, `normal-frame.png`, `range-menu.png` and
`second.png`. The launcher underlines the matching label and directory,
the title changes on edit and the second task identifies its view.
The three-root peak after maximising was 1,255,536 pixels, 1,227 buffer
pages and 917 copy pages. The 1,036,800-pixel result above was the
earlier `multi-edit` workload without maximising. These counters retain
individual peaks across different points in the run.

| Edit sample | Arm | x86 |
| --- | ---: | ---: |
| First root admission to first shown frame | 115 ms | 86 ms |
| First two-view job, PID 38, samples | 91 | 81 |
| Edit to next shown frame, median / p95 µs | 40,094 / 55,263 | 52,972 / 145,922 |
| Hidden guest Edit, PID 46, resident | 3.7 M | 3.8 M |
| CPU time before and after about 10.5 seconds | 0.26 s both | 0.14 s both |

Use `cargo xtask desktop-report target/j911/frame-arm.log` and the
corresponding x86 log. The first interval starts at the second root's
admission alongside the terminal. It excludes earlier launcher and
verification work. The edit interval starts at committed text delivery
and the next frame may be unrelated. Idle observations use the two
`ps -a` screenshots at 10 ms precision. TCG tests ran concurrently.

### Visual review of the integrated baseline

A review of 88 saved frames from both architectures compared the
1280×800 fixtures to the 1920×1200 references. These observations
precede subsequent shell changes. Local examples are under
`target/arm-boots/apps-91862`, `target/sumi/boots/apps-91920`,
`target/sumi/aarch64/login` and `target/sumi/boots/graphical`.

| Mockup | Evidence and gaps |
| --- | --- |
| 01–02 | Boot log and trusted status row visible. Splash handoff, console flash, failure and missing-pool scenes unverified. |
| 03 | Greeter, lock, focus and refusal shown. No layout selector, pointer or shutdown button in these frames. |
| 04–05 | Console 1 shell and prompt history visible. Independent login scenes for the other four seats still needed. |
| 06 | Overlap, focus and tasks visible. Only close appeared in frames and two Edit windows had the same title. |
| 07–08 | No menu or switcher captures in this set. |
| 09 | Range menu shows focus, bevels and disabled commands. Complete font and widget comparison pending. |
| 10 | Live result, origin, launch and pin hints visible. Missing icon and match emphasis. PATH search and command drafts need separate captures. |
| 13 | Protected administration shows identity of the account, action and keyboard hints. Framed controls and app identity absent. |

### B2 and storage failure cases

On the changes following `8d4ea4dd`, both `multi-{arm,x}.log` runs
passed seven boots each. Both architectures used the same disk within
a run. The first boot installed an external Rust bundle after image
assembly, checked the running list, typed action and scoped reset, and
installed the system copy from a separate administrator prompt. It
checked ambiguous names and removed a running home copy. Four terminals
and Sketch reached five mapped roots, 20 handles, 1,347,200 pixels,
1,319 buffer pages and 389 copy pages. The next launch failed and
closing one terminal allowed a new launch.

The second boot exercised rich and plain exchange and drag receipts.
The next three boots checked grouped denial, grant, partial revocation,
a different user's independent install, denial and removal, and the
first user's surviving decision. The second account could see the
system installation and could not remove it. Replacement invalidated
the grant, including a change during review. The editor workflow
covers explicit activation and quit, rejection of a stale default
handler, selection of the replacement and remount of saved documents.

The guest account also opened an extra test stream on its home catalogue
and left it unread through 33 creates. The regular workers kept running.
Recovery required overflow, scan and acknowledgement, invalidation
across a simulated disconnect and a real new registration with the
same names and Kura object IDs. This exercises the production retry loop.
A restart of the entire storage service remains unverified.

Between boots five and six, the runner obstructed the policy staging
name in the offline disposable image. Remember had to fail, the
permission list and another launch had to fail closed, and no new
window or second review could appear. The runner compared all durable
policy bytes before removing the same obstruction. Boot seven required
a new protected decision, successful launch and both remembered grants.

The focused suite passed 981 tests with one opt-in SDK test excluded.
Strict lint passed for xtask and the affected session crates. The host
suite includes revocation between a window pick and its reply,
unreadable checkpoints, injected StorageFull during a partial write
and interrupted replacement either side of rename. Filling a live
guest volume during logout remains open.

### E3 and G following bb88ff7b

Run the two SDK guest commands above. Both `hd-{arm,x}.log` runs
reassembled the disposable firmware image after logout, kept the
Kura disk and restored Edit on a 1920×1200 desktop after a 1280×800
session. The windowd test covers the reverse change, including
clamping and snap. The appd tests reload revoked policy independently
of bookmark claims and reject extra terminal commands in both the
wire format and a checksummed checkpoint.

The eighth boot in `quota-{arm,x}.log` passed on both architectures.
The fixture limits the disposable desktop state volume to its current
physical charge and fills spare metadata space. After logout, the
runner remounts the disk and checks the original 56 bytes and object
identity. A separate empty file in the test home records StorageFull
with a terminal to save. Only the application-check build writes it.
The xtask SimDisk tests separately cut power after staging, after
rename before commit and after commit, checking old, old and new
contents on remount. These are simulated cuts, not guest power loss.

Run `cargo test --manifest-path apps/Edit/Cargo.toml -- --nocapture`.
Edit tests cover graphemes, multiline replace, history, large buffers,
syntax, tabs, shared views and menu targeting. The folder browser
exposes no build action. The guest measurements above cover first
presentation, idle and text delivery. In `slow-host.log`, input through
layout took 875 µs in one debug sample while a worker held a desktop
export open. The test also cancels close and checks that late replies
leave a new Save As panel intact. This measures the editor callback
boundary only. Private file operations remain synchronous.

### D2 and launcher and login checks following 2e3af034

The integrated `desk-normal-{arm,x}.log` runs exercised the isolated
extension clients. A tiler lost management and shortcut access while
keeping geometry. An overlay lost drawing access, a scoped reader
invoked Save without input access, trusted stop invalidated a capture
tile and broker loss ended automation. The installed-app ceiling
described under D1 stays in place. These checks exercise extensions
through dedicated clients without granting them to every installation.

The new windowd host test connects real dispd state transitions to
windowd after approved capture or automation. Login, lock and an
administrator prompt each discard queued input, refuse competing
review and reject old and current epochs. Other tests cover closed
targets, password redaction, clipboard revocation, expired picks and
private commands. Kami M3 and M5 recheck access on Enter and release,
then discard pending input on reset and close. Simultaneous guest
attacks during a live prompt remain part of J.

Both `paths-{arm,x}.log` runs passed the login command above. Compare
`dvorak.png`, `path-result.png` and `path-draft.png` in the graphical
login output directories. The guest types the account with US Dvorak,
starts a password and switches back before authentication. The launcher
finds fude and opens an editable draft. The test appends arguments,
submits the command and verifies its output before exiting. Host tests
cover stale PATH rows, command and app name collisions and both manifest
and code replacement before, during and after catalogue invalidation.

### H · Catalogue watches and storage restart

Run `cargo xtask test --arch ARCH --boots --jobs 2` and inspect the
Kura subtest separately from the suite result. In both `boots-arm.log`
and `boots-x.log` the guest reported `watch reopened after restart`
twice, once on the saved-view fork and once on the original test disk.
The old channel fails after kurafsd stops. A new registration and rescan
must find the committed note before the runner accepts the old directory
closing. Both Kura subtests passed recovery, the offline comparison and
refusal of the fenced disk.

The guest storage test exercises create, rename and removal. The
applications tests above exercise real overflow, coalescing and a forced
reconnect in the appd worker. The broker subscribes to both roots before
enumeration. Host tests inject concurrent invalidation, bound failed
reconnects and deliver stale launcher packets through the broker before,
during and after rescan. Manifest-only and code-only changes both fail
identity checks. The retained choice also stays blocked after an empty
listing followed by a replacement. Nested changes may require explicit
refresh. These tests do not promise an appd session survives storage loss.

### Integrated recovery, stress and performance

Both architectures ran the following commands with disposable storage.
The normal, control, terminal, login and faults runs use the 8 GiB
profile. Pressure and power have their own smaller fixtures.

```sh
cargo xtask desktop --arch ARCH --gpu virtio --headless --timeout 450
cargo xtask desktop --arch ARCH --gpu virtio --headless --control --timeout 450
cargo xtask desktop --arch ARCH --gpu virtio --headless --terminal --timeout 450
cargo xtask desktop --arch ARCH --gpu virtio --headless --faults --timeout 450
SUMI_GRAPHICS_STRESS=loss cargo xtask desktop --arch ARCH --gpu virtio --headless --timeout 335
SUMI_GRAPHICS_STRESS=disconnect cargo xtask desktop --arch ARCH --gpu virtio --headless --timeout 335
SUMI_GRAPHICS_STRESS=mixed cargo xtask desktop --arch ARCH --gpu virtio --headless --timeout 335
```

The `desk-normal`, `desk-control`, `desk-terminal` and `faults`
logs and the three `stress-*` profiles passed on both architectures.
The normal run recorded a failed GPU presentation, fallback to the
boot display and verified recovery after reopening the GPU. Mixed
stress admitted, completed and released 1,005 frames on each machine.
These are virtual device and service failures. The tests do not
establish physical unplug support or Stage 6 storage rescue.

Each normal run measured 32 commit-to-FrameDone callbacks per size
and trace setting. The table gives guest microseconds. The trace-on
p95 at 632×768 was below the milestone 0 sample on both machines
(89,821 on Arm and 128,193 on x86). At 480×300 the corresponding
baseline was 30,731 and 22,668. Concurrent TCG workloads and changed
display paths preclude attributing the difference to one change.
See C2 and the maximised Edit measurements above for resource peaks.

| Guest and trace | 480×300 median / p95 | 632×768 median / p95 | Snap / restore |
| --- | ---: | ---: | ---: |
| Arm on | 16,305 / 17,903 | 39,805 / 43,076 | 40,075 / 15,918 |
| Arm off | 15,388 / 16,558 | 35,500 / 40,282 | 37,848 / 14,175 |
| x86 on | 16,761 / 17,434 | 48,558 / 50,316 | 47,825 / 17,011 |
| x86 off | 17,219 / 18,292 | 50,640 / 66,894 | 60,183 / 15,383 |

### F1 and F2 · Frame menus, consoles and user changes

Following `a0e903a9`, the first editor runs (`frame-menu-{arm,x}`)
exercised the menu but exceeded the 160 second budget before logout.
The runner now exercises that menu after reboot on the larger display.
Both `hd-menu` runs passed with the original deadlines. Inspect
`frame-menu.png` under `target/arm-boots/apps-43437` and
`target/sumi/boots/apps-43730`. The client grew to 1912×1138 and
returned to 800×600.

```sh
SUMI_LOGIN_SOAK=1 cargo xtask desktop --arch ARCH --gpu virtio --login --headless --timeout 450
cargo xtask desktop-pressure --arch ARCH --gpu virtio
cargo xtask desktop-power --arch ARCH --gpu virtio
```

The first Arm soak stalled during authentication in session seven
(`handoffs-arm`). Both `again-arm` and `handoffs-x` passed. Sessions
4–15 alternated login names on the second boot, opened Suzuri terminals,
snapped and restored windows and drained all tracked resources at
logout. The soak verifies the session number and does not independently
read back the account name. The applications checks exercise separate
home installations. Both pressure and power profiles passed on both
architectures.

The Bochs login runs on Arm (`console-normal-arm` and `console-arm`)
passed at both sizes. The large VGA and Virtio runs on x86
(`vga-large-x` and `console-x`) passed too. Each run checked for
premature console presentation and captured the login and shell on
each of the five consoles. The fault and login checks exercise F12.
Power remains behind authentication under
[O2](../../invariants.md).
Stage 6 rescue remains open.

### Boot suite exceptions

Neither initial `--boots` suite passed as a whole. Both graphical
logins on Arm timed out during account verification and passed in
the separate Bochs runs above. On x86 the initial services, consoles
and shutdown checks failed (silent console, flood and a 5,114 ms
verification against a 2,000 ms budget). All three passed on
`boots-repeat-x`, a snapshot before moving the SDK menu probe.
That repeat failed fude-term at 3,169 ms and timed out checking a
dropped pixel during a large VGA drag. The first x86 run passed
fude-term and the large VGA retry passed the drag. The separate
passes left a clean aggregate run outstanding until the full suite below.

### Independent clients and the public SDK

Before the keyboard menu fix, all 5,278 tracked files outside
`docs/` matched the test copy in `target/r10` in content and executable
mode. Both `final-app` runs passed all eight boots on that copy.
The desktop-click regression failed before the fix. Passing the
validated menu ID separately from focus fixed it without creating
a focus event. Both `menu-fix` runs passed. A second regression
showed that the menu could consume a held key's release. Both
`held` runs passed after resetting the client's input epoch on
entry with outstanding keys. Host tests check releases before and
after dismissal for both keyboard and pointer entry. A subsequent
host regression covers Super+Esc during a panel or tray drag. The
owner keeps the release and the next click reaches the application.
Both `passive` editor runs passed with the fixes from `115c6057` and
the independent client changes in this revision. The isolated tree
of `115c6057` passed 632 tests and strict linting.

Both `interop` terminal runs passed
the C client's refusal of a second window on the older protocol.
Host tests exercise a Rust 1.1 offer negotiating 1.0, stale grants,
window picking, hidden worker completion and shared close decisions.

Both `alongside` editor runs mapped Edit, Suzuri and the external
Rust Sketch example together after the display change. The runner
requested close with Sketch in front, checked that a launch retired,
kept Edit running and compared saved bytes after logout and remount.
The retirement check does not independently identify Sketch. Inspect `alongside.png` under
`target/r10/target/arm-boots/apps-81105` and
`target/r10/target/sumi/boots/apps-81754`. The opt-in external build
and bundle test passed on both architectures (`sdk.log`).

### Follow-up on QEMU 11.1.4

The earlier Phase 9.11 runs used Homebrew QEMU 9.1.0. Git excludes
`third_party-fetched/`, so the new worktree initially used the fallback
on PATH. Copying main's local QEMU installation with matching firmware
and ROMs restored the configuration in the [architecture guide](../../arm64.md).
Both `cargo xtask doctor --arch ARCH` checks reported 11.1.4.
The optional Doom engine and WAD were absent in this worktree.

The following paired guest logs are under `target/j911` with `-arm.log` and `-x.log`
suffixes. Normal desktop profiles used VirtIO, TCG, four CPUs and 8 GiB.

* `dc4cead4` passed 651 focused host tests and strict lint. The
  `q11-edit` runs passed the post-close check for a fresh terminal edit
  after launch retirement. The `q11-soak` runs exposed early submission
  of the administrator prompt on Super+Enter. A host test reproduced
  this. The fix consumes modified Enter, Escape and Backspace and
  arms repeat only for accepted Backspace. Both `box` runs passed the
  login command with `SUMI_LOGIN_SOAK=1`, including Ctrl+V and
  Super+Enter at login, lock and administration. Both completed
  sessions 4–15 with alternating authenticated UIDs 1001 and 1002,
  fresh terminal edits, snap, restore, zero tracked resources and
  empty jobs. A replay rejects a correct session number with the
  wrong UID. The display state tests separately checked competing
  review, capture and automation requests and stale input.
* `07b58ee8` passed 656 focused host tests and strict lint. Both
  `live12` desktop runs checked an overlay losing drawing while
  retaining geometry, denied pixel reads and unsubscribe across a
  confirmed move. The tiler rejected an obsolete generation locally
  before using the current one. The session owner waited for two
  deferred votes before releasing the helper's cancellation. The
  writer held an unpublished file open. Both apps retained their
  edited drafts, rejected stale votes and committed on retry. The
  forced run left only the unpublished file and drained processes,
  threads, frames and kernel bytes to zero. A host regression also
  covers a rejected Backspace repeating after Super is released.
* `aa7bda27` passed 609 focused host tests and strict lint. Both
  `live13` desktop runs replaced the selected path before delivery.
  The client read the approved object and could not open a sibling
  or raw disk, keyboard or mouse devices. The live Meter issuer
  distinguished private, unsupported and exported actions. It waited
  for the background process to leave the list after quitting and
  rejected both discovery and invocation on the retired target.
  Host checks exercised translated Arabic layout at 2×, mirrored hit
  targets, keyboard actions and a stable redacted accessibility snapshot.

* `aae449eb` passed 616 focused tests and strict lint.
  The resize test interleaves two clients across 64 cycles and exhausts
  the copy budget. It verifies neighbour progress, release accounting
  and return to baseline. Both `hidden14` runs delivered two worker
  completions through the Sumi port while hidden in each Rust dispatch
  mode. Each rejected the final completion after destroying its window.
  Both `loss14` fault runs crashed dispd with a deferred close pending.
  The resulting windowd exit left the draft intact. The client refused
  both the old vote and the stale target. The controller killed the
  surviving process and verified zero job usage. Direct windowd
  termination was a separate step.

The editor and desktop scripts used the commands above. Use the
`--login` command with the soak variable for the `box` runs. The
initial editor and desktop runs preceded the later fixture additions.
These results do not imply that every test ran on one revision.

### Combined shell and application checks

`9f060e3a` passed 617 focused host tests and strict Clippy.
The `public15` desktop and `menu15` login runs preceded only the
host-only concurrent copy test. All other tracked files matched.
Use the normal commands above with VirtIO on each architecture.
The `hd15` repeats add `--large` to login. Both sizes passed on both
architectures. The pointer moved from the centre into the password
field and a click changed focus before the refusal check. F8 exercised
Dvorak and the return to US layout with partial input.

The frame menu was open with Minimise highlighted when the desk locked.
The runner compared the entire 202×210 region before opening and after
unlock, before sending the next command. See `lock-menu-row.ppm` and
`after-lock-menu.ppm` in `target/j15/target/sumi/aarch64/login`,
`target/j911/hd15-arm-captures` and the `graphical` and `graphical-hd`
directories in `target/j15/target/sumi/boots`. The standard login
directories contain the later `soak15` captures.

Both `soak15` runs reached session 15 and drained the final job.
Both targets passed `terminal15`, `control15`, `faults15`, `mixed15`,
`loss15` and `disconnect15` with the corresponding switches or
stress variables above and a 450 second timeout. The `apps15` and
`edit15` runs passed the applications and editor checks on both targets.
The external Rust workflow built, bundled and ran Sketch on both
guests in `external15-both.log`.

```sh
cargo xtask applications-check --arch ARCH --gpu virtio
cargo xtask editor-check --arch ARCH --gpu virtio
cargo test -p xtask --test cargo_sumi external_build_bundle_run -- --ignored --exact
```

The `public15` runs measured 32 commit-to-FrameDone callbacks per cell.
Values are guest median / p95 in microseconds. The full suite was
running concurrently. These are development samples.

| Guest and trace | 480×300 | 632×768 |
| --- | ---: | ---: |
| Arm on | 13,271 / 13,899 | 32,732 / 36,263 |
| Arm off | 12,709 / 14,127 | 31,811 / 33,360 |
| x86 on | 17,702 / 18,132 | 52,112 / 54,187 |
| x86 off | 17,481 / 18,052 | 52,057 / 53,010 |

All four trace-on p95 values were below the milestone 0 samples above.
Windowd's highest sampled frame counts were 6,034 on Arm and 6,042
on x86. Both five-terminal samples matched C2 with 20 handles,
1,584,000 pixels, 1,550 buffer pages and 310 copy pages.
The HD editor runs reached 2,492,656 pixels, 2,435 buffer pages and
2,125 copy pages with two mapped roots. This differs from the earlier
three-root C2 workload.

Both `pressure15` and `power15` profiles passed with their own budgets.
Together with the no-pool diagnostic, console checks, authenticated
power policy and visual differences below, this closes F2. It leaves
Kura Stage 6 rescue in I and the broader combined review in J.

### Full suite on the integrated branch

```sh
CARGO_BUILD_JOBS=4 cargo xtask test --all-arch --jobs 1
```

At `aa7bda27` this command exited 0 in the dedicated Git worktree.
See `target/j911/full13.log`. Both architectures passed, including
the two graphical sizes, no-pool diagnostic and pressure checks.
The cross-architecture Kura disk exchange passed from x86 to Arm
and back. HVF passed services, login and reopen at both sizes and
desktop power. One x86 account check took 891 ms, above its 800 ms
warning threshold and below the 2,000 ms bound. Both targets skipped
optional Doom. This run closes the aggregate failure described above.
It predates the new worker, resize, shell and login checks, which ran
separately on both targets.

The first isolated attempt exceeded the QEMU monitor socket path
limit. A shorter archive lacked Git metadata for the build identity
and ignore checks. The final run kept the checkout unchanged until
completion. The separate guest runs used their own images and disks.

### Two document opens and Reopen

The normal desktop runs after `b0133a5c` passed on both architectures
(`opens17-arm.log` and `opens17-x.log` in `target/j911`). Each used
the same VirtIO command with a 450 second timeout. The issuer queued
two separately approved read handles and a bare launch on one channel
before reading any replies. The client required both file contents in
order, refused a missing transfer and required Reopen without a file.
The issuer checked ordered replies with the same instance ID. This
retains the path replacement and private sibling checks. The host test
`simultaneous_opens_use_one_startup_and_no_blank_document` controls
the readiness boundary explicitly. The guest does not control when
the new process becomes ready relative to the second send.

### J4 · Qualification on 924833c9

Every run in this section used revision `924833c9`, which includes J1–J3,
with no tracked source changes (only these two plan documents were being
edited during the later runs). The runs used TCG, four CPUs, `--gpu virtio` and
disposable images. The desktop runs used the 8 GiB profile. Pressure has
its own smaller fixture. Logs are `target/j911/j4NAME-{arm,x}.log`.
For most runs a `NAME.samples` file next to the log counts the
`qemu-system` processes once per second. A peak of 1 means the guest ran
alone. A peak of 2 means another session's guest overlapped the run, and
its timings count as functional evidence only. The host test log
`75d4f2cfefb9908cec90376d9e9df9364a1b3cc7.log` is named after the
revision's tree. It holds 798 passing host tests for windowtest, appd,
kami, sumi, sumi-app, windowd, sumi-input, sumi-proto, Edit and xtask.

| Run | Command (ARCH is aarch64 or x86_64) | Arm | x86 | Peak emulators |
| --- | --- | --- | --- | ---: |
| desk | `cargo xtask desktop --headless --timeout 450 --arch ARCH --gpu virtio` | Pass | Pass | 2 / 2 |
| quiet | desk, started with no other emulator running | Pass | Pass | 1 / 1 |
| soak | desk with `--login` and `SUMI_LOGIN_SOAK=1` | Pass, 15 sessions | Pass, 15 sessions | 2 / 2 |
| edit, soloedit | `cargo xtask editor-check --arch ARCH --gpu virtio`, twice | Pass | Pass | 2 and 1 / 2 and 2 |
| slowedit | edit with `SUMI_EDIT_SLOW_IO=1` | Pass | Pass | 2 / 2 |
| mixed | desk with `SUMI_GRAPHICS_STRESS=mixed` | Pass | Pass | 2 / 2 |
| loss, disconnect | desk with `SUMI_GRAPHICS_STRESS=loss` or `disconnect` | Pass | Pass | Not sampled |
| pressure | `cargo xtask desktop-pressure --arch ARCH --gpu virtio` | Pass | Pass | 2 / 2 |
| fault | desk with `--faults` | Pass | Pass | 2 / 2 |
| term | desk with `--terminal` | Pass | Pass | Not sampled |
| ctrl | desk with `--control` | Pass | Pass | Not sampled |
| apps | `cargo xtask applications-check --arch ARCH --gpu virtio` | Pass | Pass | Not sampled |
| external | `cargo test -p xtask --test cargo_sumi external_build_bundle_run -- --ignored` | Pass | Pass | Not sampled |

**Timing.** The quiet runs repeat the milestone 0 fixture with 32
commit-to-FrameDone callbacks per cell. The values are guest
microseconds, median / p95. Each resize is a single sample. Both
samples files contain only 0 (before boot) and 1. The overlapping
`j4timed` runs (peak 7 on Arm, 9 on x86) and the `j4desk` and `j4solodesk`
values are superseded.

| Guest and trace | 480×300 median / p95 | 632×768 median / p95 | Snap / restore |
| --- | ---: | ---: | ---: |
| Arm on | 10,210 / 10,835 | 26,465 / 28,520 | 26,498 / 11,092 |
| Arm off | 9,788 / 10,429 | 26,039 / 26,847 | 26,960 / 10,654 |
| x86 on | 16,426 / 20,365 | 48,204 / 59,609 | 48,865 / 20,080 |
| x86 off | 16,738 / 20,231 | 50,657 / 62,422 | 58,374 / 17,412 |

Every Arm median and p95 is below both milestone 0 and the C-era
integrated sample under
[Integrated recovery, stress and performance](#integrated-recovery-stress-and-performance).
The trace-on p95 at 632×768 is 28,520 against 89,821 and 43,076.
The x86 medians are within 3% of the C sample in every cell. The x86
trace-on p95 values are 17–18% above C (20,365 against 17,434 and
59,609 against 50,316). With tracing off the 480×300 p95 is 11% above
C (20,231 against 18,292) and the 632×768 p95 is below it (62,422
against 66,894). All x86 values are below milestone 0, whose trace-on
p95 values were 22,668 and 128,193. The x86 trace-off slowdown in
`quiet-x.log` (279,880 / 420,207) did not recur. This is one quiet
run per architecture. Milestone 0 used 512 MiB and the boot display,
so the comparison is indicative only. Nothing here measures typing
latency. The first desk was presented 3.5 s (Arm) and 3.7 s (x86)
after boot.

**Peaks.** The table gives the capacity record with the most pixels in
each run. Edit reached 3 mapped roots and 12 handles, and pressure 2
and 8, in records with fewer pixels. The peaks were identical on both
architectures. Where an earlier run used the same workload, the
peaks match it exactly.

| Workload and run | Mapped | Handles | Pixels | Buffer pages | Copy pages | Matches |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| Five terminals, soak | 5 | 20 | 1,584,000 | 1,550 | 310 | C2 |
| Four terminals and Sketch, apps | 5 | 20 | 1,347,200 | 1,319 | 389 | Sketch admission run above |
| HD Edit, edit | 2 | 8 | 2,492,656 | 2,435 | 2,125 | HD editor runs above |
| Pressure | 1 | 4 | 938,736 | 917 | 917 | — |

In the soak the last lock used 1,799 frames on Arm and 1,881 on x86,
below the 2,048-frame guard. Soak15 recorded 1,803 and 1,879.
Mixed stress offered, admitted, completed and released 1,005 frames
on each machine with no skips or stale submissions. Loss and disconnect
recovered the GPU and verified the inactive head. The terminal run built
TCC window clients and delivered one C disconnect on both targets.

**New guest checks from J1–J3.** These checks passed on both
architectures in the runs named.

- *Panel reflow (desk).* A snapped client followed configure serials
  through 632×738, 632×768 and 632×738 as the 30-pixel panel was
  mapped and withdrawn. The bar rebound to the active application.
  The client returned to 480×300.
- *Installed geometry observer (desk).* The installed Snow observer
  saw geometry only. Its identity and inspect lists were unavailable
  and capture was refused. A resubscribe returned the same items at a
  newer revision. After its permission reset it received an empty
  resync and could not subscribe again.
- *Remembered document (desk).* After a reboot, a private bookmark
  whose file was replaced by an equal-byte object was refused as
  stale. The old object was still live.
- *Ordered opens (desk).* The first two documents went to one
  instance. A third document followed by Reopen also went to a single
  instance.
- *Prompt counts (apps).* Each policy boot forbade any protected
  review outside the explicit launches, for exactly 2, 2 and 3
  reviews. Adding a scope to an installed copy cleared all earlier
  decisions. A replay test fails on one extra or missing prompt.
- *Frameless reader (fault).* A frameless client stopped reading.
  Consoles 1–5 and the desk still switched by keyboard while the job
  was alive. Its job was then reclaimed, leaving zero frames and
  kernel bytes.
- *Deferred close on direct compositor death (fault).* A pending
  close kept the draft after windowd was killed directly, as well as
  after the cascading failure. Stale votes and targets were refused,
  and the client was killed and drained.
- *Greeter shortcut (soak).* A launcher shortcut at the greeter did not
  launch anything in the next account. A replay test catches a delayed
  second terminal.
- *Translated controls and quiet mode (desk).* The gallery activated
  Dutch and right-to-left controls and left the secret field's snapshot
  unchanged. Quiet mode hid a completed notice, and leaving quiet mode
  restored it.
- *Worker document I/O (slowedit).* The feature-gated Edit build
  held each process's first write on its worker. Typing in the tab that
  started the save released the write, so the window kept accepting
  input during the save. After reboot a window close raced the
  delayed write. The exact-byte remount checks still passed.

**Known gaps after J4.**

- G4 publisher continuity needs signing support. Without it, any added
  scope clears all earlier decisions.
- G5 broad launch scopes remain withheld.
- G11 scheduling between independent issuers is unmeasured. Opens17
  and the J4 desk overlap requests on a single issuer only.
- A refused capture cannot yet tell an outdated display epoch from a
  missing grant. Both return `UNAVAILABLE`, which is all the Snow
  check asserts.
- Stage 6 storage recovery (I and the dependent J rows) is blocked on
  KuraFS Stage 6. This covers missing and degraded pools, storage loss
  under running applications, rescue to an independent console, and
  normal boot after an interrupted recovery.
- Physical GPU unplug and scale change, typing latency, and a visual
  review of mockups 01–10 and 13 on the combined display are still due.
  So is release approval.

### J · Graphical and lifecycle cases

The logs cover successive development builds. Repeat all cases on one
recorded combined candidate. Host evidence includes `candidate5.log`, `latest.log`,
`authority10.log` and `interop-host.log`. Guest
names refer to `target/j911/NAME-{arm,x}.log` for aarch64 and x86_64.
Desk means `desk-normal`, Terminal means `desk-terminal` and `interop`, Apps means
`multi` and `frame-app`, and Edit includes `multi-edit`, `frame`, `hd-menu` and `alongside`.
Open items indicate limits of the cited evidence.

| Case | Observed | Still to demonstrate |
| --- | --- | --- |
| G1 | Public15 returned to console 1 and back after bar, switcher, launcher and tiler changes. The same client redrew on keyboard input. Host windowd management tests checked focus, the 30-pixel reservation and full height on detach. [J4](#j4--qualification-on-924833c9) desk followed one client's configure serials through the 30-pixel panel reservation and back. | A geometry subscription survives tiler management withdrawal until exit. |
| G2 | Live pick distinguishes same-title clients by admitted PID. Desk refused an unauthorised Hello and a transferred helper. Death revoked both endpoints. Faults killed a client with a submission outstanding. The tiler rejected an obsolete generation locally in live12. Host tests use a reused ID. | Exercise a reused ID across live replacement. |
| G3 | The pet in live12 lost drawing, kept geometry, could not read title, process or pixels and saw no updates after unsubscribe across a confirmed move. Host tests checked revisions and capture authority. [J4](#j4--qualification-on-924833c9) desk repeated it with the installed Snow observer, including refused capture, resubscription and an empty resync after reset. | None beyond the release repeat. |
| G4 | Apps checked grouped review, denial, relaunch and replacement. Desk checked Once, Kura policy recovery and live revocation. Host policy tests checked a silent narrowed launch, one added right, changed code and failed saves. [J4](#j4--qualification-on-924833c9) apps counted exactly 2, 2 and 3 protected reviews across the policy boots of one run, with every other prompt forbidden. | Signed publisher continuity is unavailable. |
| G5 | In live13 the selected path was replaced before delivery. The client read the approved file. Sibling, block, keyboard and mouse opens failed. Desk cancelled a picker. Host denied links and revoked restore. [J4](#j4--qualification-on-924833c9) desk refused a remembered bookmark after an equal-byte replacement across reboot. | Broad launch scopes remain withheld. |
| G6 | Login exercised administrator refusal and cancellation. Host denied capture and automation at login, lock and administration, and checked primary revocation. Desk rejected stale capture. | Run overlay, clipboard, capture, automation and shortcut attempts against protected screens. |
| G7 | Host checked malformed sizes, occlusion, queue saturation and two-client resize pressure. The real strip conversion read an atomic test source during concurrent colour updates. Faults checked pressure and rollback. Mixed stress checked releases. | The host test models the VMO read callback. Kernel-level overlap was not measured. |
| G8 | Login switched during a drag. Faults restarted windowd and dispd. Stress loss and disconnect passed. Host checked scale and output removal. In [J4](#j4--qualification-on-924833c9) faults, consoles 1–5 and the desk switched by keyboard while a frameless client had stopped reading. | Live unplug and scale change. |
| G9 | Login tried an unlinked console client before and after lock and mapped a linked one. Host tests checked session reuse, console and UID matching and primary revocation. The box runs checked alternating UIDs and cleanup. The [J4](#j4--qualification-on-924833c9) soak alternated accounts through 15 sessions and refused a greeter shortcut into the next account. | Repeat every stale action, selection, instance, token and handle after login in a single guest scenario. |
| G10 | Terminal15 ran TCC and Rust clients in both dispatch modes and delivered one C disconnect. A host offer of 1.1 negotiated 1.0 and required missing features failed. C rejected a second window and continued with the first. | Only minor 0 ships. |
| G11 | Desk exercised coalescing and typed Fude commands. Live13 checked private command refusal and Meter exit, then rejected discovery and invocation. Edit opened an external file and cancelled logout. | Both opens17 runs overlapped requests on one issuer. Separate issuer scheduling remains unmeasured. |
| G12 | Desk checked keyboard and semantic Save. Apps exercised drag refusal. Host tests checked Arabic layout, mirrored hit targets, redacted accessibility state, independent primary and quiet mode. [J4](#j4--qualification-on-924833c9) desk activated Dutch and right-to-left gallery controls with an unchanged secret snapshot, and hid and restored a notice in quiet mode. | Gallery coverage only. A full translation and accessibility review remains. |
| L1 | Terminal15 verified attach, exit and callback order in Rust and C delegates and loops. The C delegate uses truncated storage in `user/c/window/check.c`. | Sequence checks cannot detect every invalid read. |
| L2 | Host appd tests submit two opens before readiness, then a third and Reopen. They check payload order, one startup, sibling isolation, explicit routing and loss during startup. Desk coalesced launches. | Opens17 checked ordered delivery and one instance in the guest. [J4](#j4--qualification-on-924833c9) desk also sent a third document and Reopen to a single instance. Exact handler counts remain host exercises. |
| L3 | Desk switched F6 to F1 and back with an inspector. The responder went from 2 to 0 and back to 2 with one additional activation. Host tests included lock and rejected stale visible keys off desk. | Combine lock with the inspector in the guest. |
| L4 | Desk verified keyboard and semantic Save. Host rejected private exports and invalid scopes. Live13 denied private commands and refused requests after exit. | Files integration belongs to Phase 10. |
| L5 | Host tests cover observer removal, reposting, reentry, thread ownership and stale generations. Both hidden14 runs checked hidden and late completion through the port inbox. | Callback mutations were checked on the host. |
| L6 | Edit opened two views. Desk exercised last-window quit and a windowless tray owner. Host checked deferred cancellation and stale votes. | Two host views share one decision on retry, reject the old ticket and save once. Repeat in visible background mode. |
| L7 | Live12 combined a pending save and peer cancellation. Both drafts survived and committed on retry. Force skipped publication and drained both jobs. Host preserved queued work on cancellation. | No claim of durability for unpublished bytes. |
| L8 | Desk revalidated a checkpoint after reboot. Host covered scale, removal, opt-in, revoked access, malformed state, crash loops and terminal replay. | Edit changed output on reboot. Draft recovery is deferred to 10.7. Recheck expired access in a live restore. |
| L9 | Desk exercised typed exports. Host checked filtered discovery, authority, result type and no retry on uncertain completion. | I3 object watches and write access belong to Phase 10. Catalogue watches cover a different interface. |
| L10 | Edit opened and saved documents. Desk cancelled a picker and preserved a competing writer. Host tests cover failed Save As, mixed batches, editing during save and revert. [J4](#j4--qualification-on-924833c9) slowedit held the first write on Edit's worker while typing continued, and raced a close with it. | Draft recovery and Kura history rights remain separate. |
| L11 | Both loss14 runs preserved a draft through desktop loss during deferred close, refused stale votes and targets and verified zero job usage after forced termination. [J4](#j4--qualification-on-924833c9) faults repeated the pending vote on direct windowd death. | None beyond the release repeat. |

### M1–M6 · Context menus

| Case | Guest and host evidence |
| --- | --- |
| M1 | Edit checks the selected text, file range and inactive tab. A successful export and the bytes on remount distinguish the intended document. |
| M2 | Shift+F10, keyboard selection and Escape run in the guest. Host tests exercise type-ahead, submenu movement, disabled rows and focus restoration. |
| M3 | Kami revalidates the target on Enter and pointer release. Shared command tests cover access changes and prevent fallback after invalidation. |
| M4 | Placement tests cover the edges and scaling. The dialog test exhausts popup capacity and checks fallback. |
| M5 | Menu15 and hd15 opened a frame menu, highlighted Minimise, locked, unlocked and compared the full menu footprint before further input. Soak15 repeated this on both guests. Host tests cover drag, parent loss, close and protected transitions separately. |
| M6 | The compositor targets the clicked window and requires a matching release. Shell tests cover task movement, launcher replacement, favourites, tray owner removal and stale notification clicks. |

### Visual follow-up to the integrated baseline

Review the login images under `target/sumi/aarch64/login` and
`target/sumi/boots/graphical-hd`. Desk examples below are under
`target/arm-boots/single-desk`. The latter predate the new frame
controls. Each table row records what differs from the reference.

| Mockup | Observed behavior and differences |
| --- | --- |
| 01–02 | The boot log and existing no-pool diagnostic work. The runner rejects text console presentation markers before the greeter. A serial check cannot exclude every transient pixel artifact. Stage 6 rescue is pending. |
| 03 | The full display shows the logo, account fields, login action, F8 layout selector and status clock. Power remains inside the signed-in Sumi menu under O2. |
| 04–05 | Compare `console-N-login.png` and `console-N-shell.png` for N from 1 through 5. Each numbered console has its own prompt, hidden password and shell. |
| 06 | The frame controls and view-specific titles above replace the baseline close-only frame. Capacity depends on the workload. |
| 07 | `sumi-menu.png` shows the isolated workspace menu. The signed-in menu also has terminal and session actions. Branding is horizontal. Favourites live in Programs for the current connection. |
| 08 | `switcher.png` shows a selected text row, workspace numbers and a count. Two identically named test clients can still look alike. |
| 09 | `gallery.png` shows the palette, type and bevels. Gallery coverage is a sample, not a complete font audit. |
| 10 | PATH and installed entries have distinct symbols and origins. Generic icons remain. Commands require review in Suzuri. |
| 13 | `admin.png` shows a protected text prompt with session, action and account on a blank background. The requester is a session identity. The framed dialog and app artwork are absent. |

## Earlier standalone results and reproducibility

Development results on `codex/phase9-11`, changes following `e081f74f`.
These runs span implementation iterations. They do not qualify a frozen
release tree. The GPU tip observed was `28fd1fa0`. The KuraFS integration
tip was `d1956ede` and the separate review reached `1ce004d4`. No branch
was merged. Reconcile QEMU, image profiles, seat budgets, protocol and
storage changes with their owners before a combined run. Stage 6 recovery
remains blocked. Keep graphical release pending.

Use both `aarch64` and `x86_64` for ARCH. QEMU TCG, four virtual CPUs,
1280×800 desktop fixtures, disposable test accounts and disks. The
desktop, application and editor commands select 8192 MiB by default.
Power and shutdown keep their own fixture profiles. No personal pool or
owner credentials were used. Raw logs remain local in `target/a5`.

```sh
cargo xtask applications-check --arch ARCH
cargo xtask editor-check --arch ARCH
cargo xtask desktop --headless --timeout 220 --arch ARCH
cargo xtask desktop --login --headless --timeout 220 --arch ARCH
cargo xtask desktop --terminal --headless --timeout 220 --arch ARCH
cargo xtask desktop --faults --headless --timeout 220 --arch ARCH
cargo xtask desktop --control --headless --timeout 150 --arch ARCH
cargo xtask desktop-power --arch ARCH
cargo xtask shutdown-boot --arch ARCH
```

| Check | Arm log | x86 log | Observed |
| --- | --- | --- | --- |
| Installed Rust and dynamic C | final-arm | final-x | Pass through Fude and Launcher |
| Typed action, reset, admin install and removal | admin-arm | admin-x | Pass, including explicit origin after a duplicate |
| Edit, watches, external file and copied bytes | copy-arm | copy-x | Pass on a fresh disk and read-only remount |
| Edit logout, restore and saved bytes | restore-arm | restore-x | Pass, job empty then fresh terminals and Edit after login |
| Suzuri copy to Edit, save, logout and restore | checked-arm | checked-x | Pass including exact remounted bytes |
| Desktop | desktop-arm | desktop-x2 | Pass including policy, shell and redraw samples |
| Login | login-arm2 | login-x2 | Pass including five text logins, switching, remount and pressure |
| Terminal | terminal-arm | terminal-x | Pass including direct siblings, draft and drain |
| Faults | faults-arm | faults-x2 | Pass including wedged reader, compositor and display service restarts |
| Control | control-arm | control-x | Pass with the desktop disabled |
| Power | power-arm | power-x | Pass |
| Shutdown | shutdown-arm | shutdown-x | Pass including cancellation. Two x86 account checks took 972 and 1295 ms, over the 800 ms warning and below the 2000 ms bound |

The host selection in `host-final.log` passed 840 tests across user-std,
Fude, PMM, xtask, the protocol and Edit. Strict Clippy passed for the
editor, affected desktop libraries, Fude and xtask. The default suite
skips the external SDK guest test. It passed on both targets in `sdk-repeat.log` using
`cargo test -p xtask --test cargo_sumi external_build_bundle_run -- --ignored`.
The full all-architecture OS suite and optional Doom assets were outside
this run.

The revised host suite in `reviewhost.log` passed 848 tests with the
same SDK exclusion. Strict Clippy passed again in `reviewlint.log` and
the host log. The added cases cover unavailable private storage, failed
verification and retry, pending consent, ambiguous removal, truncated
catalogues, initial New delivery and abandoned document starts. The
editor script also checks plain Fude launch and quit before opening an
external document.

## Follow-up to 7b0bf21d

The first commit's revised `rev-apps-{arm,x}` and `rev-edit-{arm,x}` logs
passed. Subsequent `reboot-{arm,x}` editor runs passed on both targets
under the same conditions. The main and secondary editor windows shared
one process. The test entered a comment in the second view and saved from
the main window. On a read-only remount it compared the exact bytes,
checked that a transient missing executable preserved private storage
and that a changed manifest selected a different directory. It exercised
named and default opens, rejection of a stale association before refresh,
clearing and reassigning the default, two logout drains and a new QEMU
process on the original disposable disk. Edit reopened without a document.
The saved handler then opened the caller-selected file.

Run `cargo xtask desktop-report target/a5/reboot-arm.log` and repeat with
`reboot-x.log`. The two-window Edit process had these logged timings
in microseconds, including both sizes. They measure read and conversion,
then submission through display acknowledgement. They cannot establish
key-to-paint latency, idle CPU or a release performance pass.

| Target and process | Frames | Read median / p95 | Submit median / p95 | Sampled root job peak frames |
| --- | ---: | ---: | ---: | ---: |
| Arm 37 | 57 | 29,577 / 40,420 | 42,932 / 87,241 | 51,552 |
| x86 36 | 59 | 14,277 / 101,174 | 20,800 / 23,126 | 52,176 |

Each first boot peaked at three mapped roots, 12 handles, 1,036,800
pixels, 1,014 buffer pages and 779 copy pages. Both logout drains
returned every logged windowd counter to zero. This workload used
Suzuri plus two views of Edit. Host coverage adds three roots of one
owner, pressure and readmission, full registry replacement and separate
users, grouped consent under pressure, per-view selections, inactive-tab
menus, folder navigation, dirty close and session cancellation, stale
task and tray actions, and launcher favourites.

### Picker, user isolation and restore

The `picker-{arm,x}` runs cancelled the first protected chooser, selected
an external file on the second attempt and checked the saved private copy
on remount. Both `users-{arm,x}` runs then installed Edit independently
for the second user, rejected the first user's handler and verified
different bytes under the same filename for both accounts.

On those user runs, the first two-view Edit process had these timings.
Reproduce with `cargo xtask desktop-report target/a5/users-arm.log` and
the corresponding x86 log. The timer pairs the first delivered committed
text in a group with the next accepted frame shown for that surface. It
does not prove that the frame contains the edit or include keyboard
delivery before windowd. TCG tail latency warrants follow-up.

| Target | PID | Samples | Median µs | p95 µs |
| --- | ---: | ---: | ---: | ---: |
| Arm | 38 | 37 | 160,339 | 227,104 |
| x86 | 37 | 44 | 105,345.5 | 208,968 |

Two console `ps -a` captures of the hidden second user's editor showed
3.6 M resident on Arm (PID 46) and 3.7 M on x86 (PID 45). CPU time
remained at 0.32 s and 0.17 s, respectively, over approximately 10.7 s
at 10 ms precision. These are short idle observations.

The next tests exposed races. A repaint of the first Suzuri could start
typing before the second was mapped. The login script now waits for two
mappings and retains the pixel comparison. Restored clients can finish
mapping in either order. The editor script now clicks Edit before typing.
An x86 capture also showed Enter preceding the final character in a
batched input. Kami now requests ordered input on main and additional
roots and tests interleaved printable and control keys.

The expanded `editor-check` passed on Arm in `ordered-arm.log` and x86
in `export-x.log` (before the x86 input update). It requested a protected
export with Super+S and checked the exported line in the shell. It also
appended a distinct line after each restore, verified both on remount
and checked that the replacement installation used separate storage.

The follow-up host suite in `candidate-host.log` passed 905 tests, with
one separately invoked SDK guest test excluded from this count. Strict
Clippy passed in `candidate-lint.log`. Additional tests cover a printable
key and Super shortcut in either order within one batch, plus a failed
launcher wake racing a second root change. A full broker port already
has a pending wake. Other notification failures retain the invalidation
until the broker takes it. Both architecture prerequisite checks passed.
The optional Doom source and local WAD configuration are absent.

### Follow-up to 2125db8b

Both updated editor runs (`candidate-arm`, `ordered-x`) passed with
ordered input, export and private document restore. Each ended with
zero logged window resources and an empty session job. Both login
reruns (`login-sync-{arm,x}`) passed the clipboard comparison. Desktop,
application and fault runs passed in `{desktop,apps,faults}-more-{arm,x}`.

Additional review tests in `reclaim-host.log` cover selection, caret and
scroll reset on a recycled view slot, including delayed cleanup while
a document close is frozen. Tracked root requests retain the reply pair
for the lifetime of the lease. A broker wake can reclaim a dropped peer
even if the explicit release was lost. Legacy clients still need explicit
release. Tests simulate the peer states. A live lost-reply injection is
still outstanding. Broker and shell tests now distinguish a favourite
surviving an unrelated change from an old launch key, which stays invalid.
Both favourite tests failed before the fix. The host suite passed 909
tests and strict lint passed in `reclaim-lint.log`.

### Storage pressure and warm restart

Run `cargo xtask desktop-pressure --arch ARCH` with the pressure
fixture's own memory profile. The x86 run (`pressure-x.log`) passed.
On the second boot account storage opened at 4.774 s and the desktop
registered at 4.878 s. The Arm run (`pressure-arm.log`) drained the
desktop job, closed the pool cleanly at commit 188 and restarted through
PSCI. The second boot failed at step 274 waiting for protected entry.
The display service timed out at 10.867 s, account storage opened at
20.223 s and init requested desktop startup at 20.514 s. The 10 s
startup deadline in `dispd/src/state/startup.rs` precedes that request.
Keep this recovery case open for GPU and KuraFS integration. The cause of
the storage delay remains unknown.

### Follow-up to 0c20d614

On both targets, `applications-check` (`exchange-{arm,x}.log`) restarted
on the same disk, installed Paper for the user and launched the surviving
system Sketch. Paper accepted a rich selection, sent a plain receipt to
Sketch and verified a second distinct rich selection dependent on that
receipt. The three captures show the count advancing from one to two
with “Paper replied” in between. Paper asserts both receipts on exit.
Glaze ran afterwards and the session job drained. Earlier trials raced
the first launcher registration on Arm and terminal initialisation on
x86. The runner waits for registration and the first frame after each
capacity increase. The five-root check remains required.

Both `editor-check` runs (`dirty-{arm,x}.log`) reached protected Waiting
with a shared dirty document. Cancelling resumed editing in the second
view. Remount verified the added comment. The runner also cancels a
protected export before retrying. The Open captures show range selection
and a keyboard context menu. Private row actions compare names and types,
so replacing a file with another of the same name and type is indistinguishable
at listing time. Copy Path stays inside Edit.

After those fixture builds, host regressions reproduced recycled private
row IDs after a failed refresh, paste to a rebuilt handler and scrolling
onto a disabled command despite an enabled visible alternative. All three
passed after fixes. The host suite passed 922 tests in `rail-host.log`
with the external SDK guest test excluded. Strict lint passed. Menu tests
exercise local edges at both scales, pointer scrolling, submenu ancestry,
type-ahead, mixed buttons and stale validation. Checkpoint tests simulate
interrupted staging and stale acknowledgements with one account writer.
Watch tests drive the real retry loop with simulated disconnects and
overflow. Only usable events reset the 50, 250 and 1000 ms retry sequence.
Live fault injection remains open.

### Follow-up to e8a5a837

The stale-target follow-ups passed on both architectures in
`refresh-{arm,x}.log` (editor) and `bound-{arm,x}.log` (applications).
The separately invoked SDK test passed in `rev6-sdk.log`. Under concurrent
test load, `cargo xtask desktop-report target/a5/refresh-arm.log` showed
45 Edit samples for PID 38 with median/p95 167,449/261,241 µs. The x86
repeat in `refresh-x.log` showed 42 for PID 36 with 118,924/311,979 µs.
These measure the next shown frame as described below.

**E1 and G8.** Both `applications-check` runs in `drag-{arm,x}.log`
passed an installed Sketch to Paper text copy, a refused move, a retry
with the same selection and a final copy of the removal receipt. The
test requires two rich selections, four drop checks, successful client
exits, a subsequent dynamic Glaze launch and an empty job after logout.
These early runs checked message order. The receiver counted successful
drops without keeping the text, so they cannot establish publication.

Review found that a legacy receiver could exit on an unknown move
message. The broker now requires explicit support before fetching the
data. The extended runner tries a move over Suzuri and interrupts a
second drag by switching to console 1 and releasing there. Unexpected
deliveries fail the receiving fixture. Both `seat-{arm,x}.log` runs passed
the Suzuri case, seat switch and Fude permissions listing.

In the revised fixture, Sketch takes the text out of its model and
advances the revision only after a matching publication receipt. Paper
retains the text before confirming. It checks the original line before
and after refusal and verifies all three retained lines at exit. Only
the primary window participates. The broker cannot verify that another
app is truthful or that data reached durable storage. File moves are
outside this result. The host suite in `publish-host.log` passed 931
tests, excluding the opt-in SDK test.
Strict lint passed. Tests cover premature, duplicate, expired and
mismatched receipts, changed and secret selections, refused publication,
disconnect, logout, suspension and rebind. Live process death during
publication remains open.

### Follow-up to 0365034c

The revised drag publication fixture passed `applications-check` on
both targets (`publish-{arm,x}.log`). Both `drag-confirmed.png` captures
show the two retained samples and the removal receipt. The previous
counter-only runs remain evidence for message order.

**B2, D1 and G.** The 8 GiB application fixture now uses two more boots
of the same isolated disk. Both early runs (`rights-{arm,x}.log`) passed.
The third boot adds essential geometry and desktop requests to the
user-installed dynamic Glaze manifest. Deny records both scopes.
A second launch fails with no new review. After resetting both scopes,
Remember permits both. Fude checks the remembered and live columns,
resets geometry during execution and checks that only desktop remains.
After clean logout, the fourth boot verifies that decision before
launch. The prompt asks only for geometry. After remembering it,
a manifest change and refresh invalidate both grants even with the
same path and executable. The last prompt asks for both scopes and
Allow once launches Glaze. Both sessions drain their jobs.

Fude host tests exercise those six permission rows and reject stale
replies, missing and ambiguous targets and an unterminated list before
reset. A simulated missing end marker previously allowed the reset.
The client now uses the registry capacity and requires an explicit
end marker. The first guest runs preceded this defensive check.
The updated host suite passed 935 tests (`revoke-host.log`) with the
external SDK test excluded. Strict lint passed in `revoke-lint.log`.
Still inject replacement during consent, storage failures and concurrent
user changes. The live column records broker grants and does not by
itself demonstrate observer isolation.

### Follow-up to c5bb2444

Both final four-boot `applications-check` runs passed with the Fude
list guard in `revoke-{arm,x}.log`. The updated policy captures show
the grouped request, live reset, geometry alone after restart and both
scopes after the manifest change.

**E3 and M1–M5.** The expanded `editor-check` passed on both targets
in `menu-{arm,x}.log`. Under `target/arm-boots/apps-44498` and
`target/sumi/boots/apps-44723`, inspect `pointer-menu`, `range-menu`
and `outside-dismissal` PNGs. The script selects a temporary marker by
typing `se` and Enter in the pointer menu, right-clicks within it and
dismisses the keyboard menu over New View. The first click must not
open a second view. The next click must open one. Remount checks the
exact document bytes after replacing the marker.

The `row-menu` capture shows two selected files when the pointer targets
the first. The `inactive-tab` and `inactive-closed` captures show
copy.toml closing while picked.txt stays active. Export checks the
picked text. These visual observations supplement the scripted checks.
The guest runs above precede the layout fix. Host regressions reproduced
physical letter search overriding committed text and composition keys
acting on the popup. The updated dispatcher consumes paired edits once
and uses committed Unicode for search. The keyboard layout changes were
simulated in host tests. The suite passed 937 tests in `layout-host.log`
with the external SDK guest test excluded. Strict lint passed.

Both repeats in `layout-{arm,x}.log` passed, but ordinary letters can
also pass through physical fallback. Review found the draw path disabled
text mode during a popup. The revised surface switches text ownership
through Off to clear any pending accent. A host test covers switching
from text and non-text controls and back. The expanded guest script
requires Escape to cancel an acute accent while keeping the menu open.
The focused suite passed 938 tests with one opt-in skip in
`accent-host.log` and strict lint passed in `accent-lint.log`.
Windowd still maps the US layout in this checkout.

The GPU branch moved to `d7a19953` during these checks. Its display
leases and seat changes overlap windowd, boot tools and diagnostics.
Reconcile those on integration and repeat seat, consent, drag and timing
checks. The runs here still use the phase branch's boot display.

### Follow-up to a42b4574

**E3, G and L7–L8.** Both editor runs exercised the dead key and
Escape before menu search. Arm passed in `accent-arm.log`. On x86
the second login restored an untitled window (see
`target/sumi/boots/apps-60907/restored.png`). Typing into it left a
dirty document and logout timed out in `accent-x.log`. An unchanged
retry restored new.txt and passed the reboot and byte comparisons
in `accent-retry-x.log`. A separate case still needs a single input
batch containing composition, dismissal and the next editor key.

There is a race in the shutdown path. The broker revokes leases before
broadcasting the final decision. Surface loss can therefore discard a
ready ballot before Edit's WillTerminate callback writes its bookmark.
The screenshot alone cannot establish which stage failed. A host test
reproduces the missed callback under this ordering. Kami now gives a
prepared client one bounded read on the authenticated application
channel. Only a matching Commit or Force can trigger final callbacks.
The read has a 100 ms deadline. The broker's 500 ms shared grace period
and immediate revocation are unchanged. Once the broker commits or
forces termination, Kami releases local window handles and mappings.
It no longer waits for a destroy reply on a revoked channel. Ordinary
closes still require the destroy reply. The lost-reply regression
failed before that change.

**D1 and G4.** After closing Glaze, the fourth application boot
checks that Allow once left no remembered or live access. A background
job then changes its manifest while a new review is pending. Remember
must fail to start Glaze. The script checks the completed write and the
permission row before and after refreshing the catalogue. Both checks
must succeed to launch Sketch. This exercises a manifest edit with the
same executable. Concurrent account changes, storage faults and
replacement of a running executable remain separate cases.

The expanded four-boot `applications-check` passed on both architectures
in `pending-{arm,x}.log`. These guest builds preceded the Kami shutdown
change. The focused host suite including that change passed 940 tests
with one opt-in skip in `retire-host.log`. Strict lint passed in
`retire-lint.log`.

## Evidence by milestone

**A5 and B.** The checker copies a scaffold-built Sketch bundle and C
source into the disposable disk outside both catalogue roots after image
assembly. Fude installs Sketch and compiles Glaze in Suzuri using TCC.
Both clients check launch, ready, open, close and termination order
(1, 2, 3, 4, 7, 8, 9, 10, 11, 12) against the direct client sequence.
A test-only broker option checks process success. Launch admission has
no sample-name exception. Fresh launches distinguish source, installed
generation, manifest and bound code. Suzuri retains its trusted bootstrap.
Host regressions cover interrupted install, ambiguous names, stale keys
and invalid rows exhausting the reply budget. The catalogue prioritises
valid results and reports truncation. Per-root scan limits still apply.
Each root can contain up to 256 bundle candidates in up to 1024
directory entries. Exceeding these bounds fails the scan so a partial
inventory cannot redirect a bare name.
The administrator test installs a second Sketch from a text console
after a protected password prompt. The terminal sees both origins, a
bare run fails, and removal of the running home copy allows a fresh
system launch. Fude discovers the declared integer action, receives
42 for 21 and resets geometry by installation identity. Still repeat
replacement and grant invalidation across two live user sessions. The first Arm action run raced an old terminal redraw.
The runner now waits for each distinct mapping count before opening
the next terminal. Both admin runs used these stricter assertions.

**C.** Both guests verified a high frame by allocation and access, VirtIO
block queues and headers above 4 GiB, and normal disk I/O. The expanded
profile admits five ordinary apps with independent root and transient
budgets. The measured workload used one root per client.

| Workload | Mapped | Handles | Pixels | Buffer pages | Copy pages |
| --- | ---: | ---: | ---: | ---: | ---: |
| Four terminals and Sketch | 5 | 20 | 1,347,200 | 1,319 | 310 |
| Five terminals | 5 | 20 | 1,584,000 | 1,550 | 310 |

The next launch failed at capacity. Closing one terminal allowed Glaze to
start. After the login stress run, lock used 1,754 frames on Arm and 1,820
on x86, below the 2,048-frame guard. The editor logout drained ordinary
surface counters to zero. Still exercise multiple roots from one
application, simultaneous transients and saturated event queues.

**D.** Missing permissions have bounded explanations. Revocation invalidates
pending reviews. The protected prompt and live overlay tests ran in the
desktop fixture. The installed-app policy ceiling covers geometry, desktop
and overlay. It does not expose the full D2 extension set. Test denial
across accounts and persistence failures.

**E.** [Sumi Edit](../../../apps/Edit/README.md) is a Rust std application.
The editor check types Rust, saves hello.rs twice, closes, opens a single
read-only external file with no path in the activation, and saves a private
copy. The remount checks exact bytes of both files. Save uses the existing
96 KiB atomic publication bound. Larger files up to 8 MiB are read-only.
The text exchange client is gesture-bound. The Suzuri selection
`suminine` was pasted into a Rust comment in Edit and verified on
remount. A host test rejects acknowledgement if the responder refuses
insertion. The Rust client and broker support lazy opaque rich data with
a plain fallback. Callers must mark secret fields and invalidate stale
responders. Still exercise provider death during a move,
protected replacement and folder navigation in the guest,
deferred termination under faults and slow storage. No project execution is enabled.

**F.** The launcher shows installation origin and diagnostics. Inspect a
row with secondary click, Menu or Shift+F10. A windowd test verifies inside
routing and outside cancellation. The protected UI and shell fixtures
passed on the boot display. The current editor uses a compact toolbar and
tabs. Folder navigation uses a panel. The mockup's sidebar and project
diagnostics remain absent. Visual comparisons for mockups 01–10 and 13 are
still due on the combined GPU branch.

**G and H.** Restore requires both user preference and manifest opt-in.
It checks installation identity and current rights without prompting.
Placements can carry a nonce for a single opted-in private document.
The app stores its own versioned bookmark. The editor test removes Edit from discovery,
opens the launcher, and moves the bundle back during search. The result
appears without a second search. Root watches invalidate the previous
choices. Nested edits need refresh and launch-time validation. Recheck
watch overflow and reconnection on a real service restart, changed display
geometry, interrupted state publication, revoked access, interrupted bookmark
publication and disk-full logout.

**I.** Service failure and console fallback ran on the boot display.
GPU hot loss, the integrated startup matrix and Stage 6 missing, degraded
and repaired pool boots require the corresponding integration revisions.

## J development comparison

Commit-to-FrameDone in guest microseconds for two sets of 32 callbacks,
using the same fixture as milestone 0. Both resize callbacks also arrived.
The samples were taken with concurrent test activity. Variance, especially
the slower x86 redraws, needs a quiet repeat before attribution. These
numbers do not measure key-to-paint latency.

| Guest and trace | 480×300 median / p95 | 632×768 median / p95 | Snap / restore |
| --- | ---: | ---: | ---: |
| Arm on | 28,828 / 33,181 | 80,530 / 93,690 | 108,283 / 34,201 |
| Arm off | 24,683 / 26,643 | 68,021 / 72,050 | 70,595 / 38,349 |
| x86 on | 35,836 / 37,544 | 109,829 / 113,626 | 115,832 / 56,487 |
| x86 off | 37,974 / 42,300 | 108,195 / 112,291 | 114,151 / 46,223 |

Baseline p95 for 632×768 with tracing enabled was 89,821 on Arm and
128,193 on x86. At 480×300 it was 30,731 and 22,668 respectively.
Keep startup, idle CPU, typing latency, resource peaks and a long mixed
session in the combined run.

A separate x86 repeat (`quiet-x.log`) passed without another guest
from this worktree during the measurement. With tracing enabled the
two median / p95 pairs were 38,759 / 44,539 and 100,658 / 113,642.
With tracing disabled they were 31,262 / 35,196 and 279,880 / 420,207.
The slowdown remained open until J4. Host contention from outside this checkout
was uncontrolled. The quiet [J4](#j4--qualification-on-924833c9) runs supersede these samples, and
the slowdown did not recur there.

The x86 512 MiB comparison in `review-low-x.log` passed. Tracing on
gave 32,805 / 34,496 and 93,912 / 101,748. Tracing off gave 29,988 /
33,848 and 99,322 / 109,347. The smaller guest also exceeded the
original small-window baseline. The runs do not isolate a cause.

### Local visual evidence

Under `target/arm-boots` use `apps-22396/peak.png` and the images in
`apps-70558`. Under `target/sumi/boots` use `apps-26183/peak.png` and
the images in `apps-71020`. Compare before-watch, after-watch, details,
changed, external and restored. For the action result and
both origins use action.png and system.png under apps-58144 on Arm
and apps-58875 on x86. Each repeat prints its new capture paths.

### Case ledger

Each row identifies evidence and the remaining exercise. All rows
require a repeat on combined revisions. A partial exercise carries no
release pass.

| Case | Evidence here | Still required |
| --- | --- | --- |
| G1 | Shell and launcher | Independent tiler and shell role death |
| G2 | Endpoint death and cleanup | Forgery and stale desktop IDs across restart |
| G3 | Live overlay revocation and installed geometry-only privacy (J4) | Release repeat |
| G4 | Grouped denial, scoped reset, reboot, Allow once and replacement during review | Storage faults and executable replacement |
| G5 | Scoped single-file open and copy, sibling refusal and remembered replacement (J4) | Broad launch scopes |
| G6 | Login, lock and administration | Competing capture, input and clipboard clients |
| G7 | Pressure, occlusion and readmission | Concurrent writes, storms and queue exhaustion |
| G8 | Service loss and seat switch during drag | GPU unplug, scale change and combined repeat |
| G9 | Lock, logout, switch and drain | Stale selections and cross-session actions |
| G10 | Rust, TCC and direct clients | Version negotiation and unsupported requests |
| G11 | Coalesced launch, external document, typed send | Background stop and hung logout |
| G12 | Keyboard and menus | RTL, translation and accessibility review |
| L1 | Rust and C lifecycle order | Short callback table on combined build |
| L2 | Duplicate and explicit routing tests | Full instance matrix under concurrency |
| L3 | Activity, visibility and lock | Inspector focus across seat changes |
| L4 | Local command validation | Cross-client command denial and vanished targets |
| L5 | Host generation and responder checks | Hidden worker and observer destruction races |
| L6 | Deferred votes, shared model and two guest views | Deferred two-window close and stale tokens |
| L7 | Clean drain and dirty logout cancellation | Pending saves and hung participant |
| L8 | Opt-in placement and Edit reboot | Output replacement, expired access and crash loop |
| L9 | Typed protocol tests and live discovery | Filtered discovery, overflow and no replay |
| L10 | External open, exact save and conflict tests | Batch refusal, picker cancellation and concurrent editing |
| L11 | Fault and restart scripts, compositor death during deferred close (J4) | Release repeat |
| M1 | Guest text range, multi-selected file tree and inactive tab | Repeat on combined display |
| M2 | Shift+F10, keyboard selection and host layout tests | Guest composition and accessibility |
| M3 | Command routing and stale choices | Live access removal during popup |
| M4 | Local edges, two scales and nested scrolling | Compositor and exhausted dialog slots |
| M5 | Dismissal over a live toolbar button and logout | Lock, parent death and protected prompts with popup |
| M6 | Launcher inspection, host task, pin and tray tests | Favourites, frame, task and dead tray owner |

## K development baseline at febcc8df

The audit uses mockups 03–10 and 13 and the twelve owner decisions in
the plan. These are implementation findings before new guest checks.

| IDs | Existing work and remaining checks |
| --- | --- |
| V03-1–9 | 7b4d8f81 covers the login bar, fonts, arrow, layout, padding, outline, hint and fixed user. 9150d87d adds protected power. Exercise a successful shutdown on disposable storage. |
| V13-1–4 | 1853ae20, f657c852 and 58f04840 provide the framed prompts, frozen backdrop, red rim and configurable row. V13-3 still uses session identity. |
| V04-1–4, V05-1 | The existing mark selection covers decision 5. Cell widths change when selected, the log lacks its second separator, the banner hostname lacks colour and there is no previous login line. |
| V06-1–2, V07-1–9 | The shell has a tray host and pins. The bar reserves 160 pixels and the menu has a heading, ten-row viewport, workspace and task entries and separate restart. Check real owner removal, pinned actions, power choices and all four selection colours. |
| V06-3–9 | Check title marks and ordering, replace the painted Grip hit region with edge and corner resizing, compare frame buttons, cascade, work area and window menu. |
| V08-1–3, V10-1–5 | Switcher and launcher use fixed heights of 172 and 304. Compare row counts, title and workspace columns, placement, search, emphasis, footer and terminal dispatch. |
| V09-1–8 | Audit Kami controls and fields separately from the greeter. Check mask, focus, font coverage, cross-axis sizing and the windowtest gallery at both scales. |

The B and C items and formal K5 comparisons remain separate.

### K1 console and trusted prompt checks

The guest matrix uses disposable VirtIO login images, TCG, four CPUs
and 8 GiB. Each row runs on x86_64 and AArch64 at 1280×800 and
1920×1200. Evidence paths are local to the development worktree.
Use the architecture and small or large size as the subdirectory name,
for example `target/k1cv/aarch64-large`.

| IDs | Interaction and observed result | Captures |
| --- | --- | --- |
| V04-1–4, V05-1 | Reject a bad password, log in on 2 and 3, visit F12, shut down cleanly and boot the same disk. The prior successful login on 3 survives reboot and another failed attempt. The active cell is light on dark, the banner hostname blue and the login mark replaces the idle host. | `target/k1cv` with `0password.png`, `0failed.png`, `0second.png`, `0log.png`, `1reboot.png`, `serial0` and `serial1` |
| V13-3 | Run `ps -a` and request a driver restart with devctl. Both prompts name the actual system executable and display its fixed monogram. Escape cancels each request. | `target/k1final` with `ps.png`, `devctl.png` and their cancellation frames |
| V03-3 | Switch to F6, select Shut down…, authenticate with the disposable administrator and observe clean pool closure and power-off. AArch64 small also exercises masked input, refusal, cancellation and retry. | `target/k1final` with `greeter.png`, `admin.png` and `serial` |

The kernel regression runs with `cargo xtask --arch ARCH ktest sumi_kernel::user::tests::freeze::freeze_refusals_in_order`.
The capture helpers are `target/k1cv/rebuild`, `target/k1cv/run.py` and
`target/k1final/run.py`. The latter two take the per-guest launch JSON
from `target/k1cv/final` and clone disposable media.

For K5, compare the console's approximately 19 px line advance with
20 px in the reference and the additional Super shortcut in the login
hint. Unidentified executables use “Unknown executable”. Login history
is limited to 128 distinct users and may be absent or stale without
storage or a clock.

### K2 menu and tray checks

V07-1–9 use the real guest account on both architectures at both sizes.
Local `target/k2/check/{x86_64,aarch64}-{small,large}` contains the
empty-tray bar, menu, keyboard selection, Launch… result, power dialog,
cancellation and terminal. The test image has no installed Edit. The
disposable x86_64 interactive image uses an isolated copy of the test
account seed and includes the real system application. See
`target/k2/check/edit-small/{menu,edit,unpin,unpinned}.png` for opening
the installed favourite, right-clicking it and confirming removal.
The panel keeps Terminal first. The list scrolls when the existing
65,536-pixel child surface limit is reached. The compositor does not
provide the external popup shadow in mockup 07.

V06-1–2 use the panel and tray host together in the desktop walkthrough.
The empty tray exposes the bar. A live Meter registration supplies the
icon. The fixture replaces the tray host, checks hover and reopening,
toggles quiet mode, invokes the notice action and removes the owner.
The disposable issuer reserves a second component job for the panel.
No permanent system indicator is installed.

Reproduction commands use ARCH set to x86_64 or aarch64. Run the first
two at both sizes by repeating with `--large`.

```sh
cargo xtask desktop --arch ARCH --headless
cargo xtask desktop --arch ARCH --login --headless
cargo xtask desktop-power --arch ARCH
cargo test --manifest-path user-std/Cargo.toml -p sumi-shell -p appd -p windowd -p sumi-exchange --lib
cargo test -p sumi-proto --lib
```

Local monitor captures use `target/k2/check.py` with disposable boot
arguments. Power checks exercise lock, logout cancellation, restart
cancellation, warm restart and shutdown. Host `cargo test -p xtask --lib`
also reports `kura::tests::sync_retries_when_full` failing with NoSpace at
share/big1. A separate build of unmodified febcc8df reproduced that
failure. See `target/k2/baseline.log`.

### K3 frames, launcher and switcher

V06-3–9, V08-1–3 and V10-1–5 use the same live windows and catalogue as
the bar. Compare the guest captures with mockups 06, 08 and 10. Decision
10 takes precedence over the UI face in V10-2 for the 16 px field value.
The red square marks the active title. Application titles are untrusted
display strings. They are never used as the requester identity on the
protected screen.

Local evidence under `target/k3/check/` uses `target/k3/check.py` with
disposable images and the QEMU monitor. In `edit-small/`, compare
`desktop.png`, `switch6.png`, `windowmenu.png`, `launcher.png`,
`search.png` and `draft.png`. Two Suzuri windows show different working
directories. Sumi Edit is the installed system application. Shift+Enter
prepares `app run --system 'Edit'` in Fude. On ARM the PATH case prepares
`/bin/ps`. Neither capture sends the second Enter. The guest shows
`/home/guest` for the home directory. The reference abbreviates it to
`~`. Real titles, list lengths and window contents differ from the
reference. Files and Notes stay in V06-B1.

The standalone walkthrough now drags the second window into exact
overlap before asserting occlusion. Its framed non-reader stays alive
for five seconds to permit the drag and the compositor's own timeout.
The login walkthrough follows the second terminal to its cascaded
position for selection, clipboard, drag cancellation and drop.

For the three-program comparison see `target/k3/apps/edit-small/` and
`edit-large/` from `target/k3/apps.py`. Kibi runs in the second Suzuri
window. The bar stays visible below the snapped window. The corresponding
chooser captures in `target/k3/check/` cover both sizes on x86_64
(`edit-small`, `edit-large`) and ARM (`aarch64-small`, `aarch64-large`).
The formal K5 decision remains open. See K4 for the gallery.

The 8 GiB graphical image previously gave dispd the same 17,920 VirtIO
frames as the smaller profile. Both HD login runs reported no memory
for the protected copy. The expanded profile now allows another 2,560
pages, including 2,250 for a full 1920 × 1200 frame. The 512 MiB
profile is unchanged. See `target/k3login/hd-*-admin.png` before and
`expanded-*-admin.png` after. The test still rejects a bare desktop.

Run each command with and without `--large`, once per architecture.

```sh
cargo xtask desktop --headless --arch x86_64
cargo xtask desktop --headless --arch aarch64
cargo xtask desktop --headless --login --arch x86_64
cargo xtask desktop --headless --login --arch aarch64
```

The four standalone runs passed (`target/k3verify/*.run`). The small
login runs used the original budget (`target/k3login/fixed-*-small.log`).
The HD login runs use the expanded budget (`target/k3login/expanded-*.log`).
The focused host checks covered xtask desktop and image budgets, the
window protocol, windowd, windowtest, shell, terminal, Suzuri, Edit and
Fude. The real editor bundle generator was ignored in the host suite.

### K4 toolkit and gallery

V09-1–4 and V09-6 cover Kami and its underlying control tree. The
greeter already uses Mono values and a proportional label in
`dispd/src/paint.rs` and masks with bullets in `login.rs`. The control
tree masks each grapheme and splits long runs so a 4,096-byte field
still renders within the existing 8,192-byte line limit. The grey
focus outline replaces the seal colour. Status words use the existing
contrast-adjusted colours from sumi-style.

V09-5 adds IBM Plex Sans Arabic and a GNU Unifont subset with the
licenses in `assets/fonts/`. The simple renderer does not provide
Arabic contextual shaping. The subset covers U+3000–30FF, U+4E00–9FFF
and U+AC00–D7A3. Primary-only captions and shell labels retain their
existing opt-out. Early ARM login measured 3,114 frames at lock with
the tables linked into four processes that used only the primary
faces. Only fallback-capable layout now references the tables. The
2,048-frame limit is unchanged.

V09-7–8 and the gallery portion of V06-8 use windowtest's gallery
above the real bar. The issuer starts the panel and releases it
before consent. The client receives no panel authority. Initial sizes
honour negotiated policy limits. Legacy clients keep the 800 × 600
cap. A 1,104 × 640 surface fits the complete theme sheet, and 2×
uses a two-column palette with controls on the W page. Compare
`gallery.png`, `gallery-nl.png`, `gallery-2x.png`, `controls.png` and
`controls-2x.png` with mockup 09. The fixture retains the illustration,
cursor samples, translated controls and list tests. The walkthrough
checks bar pixels, tabs past a disabled button, toggles the checkbox,
selects the radio button and exercises the translated secret control.

Host commands included

```sh
cargo test --manifest-path user-std/Cargo.toml -p kami -p sumi-ui -p windowd -p windowtest -p sumi-shell -p sumi-gfx -p dispd -p appd
cargo clippy --manifest-path user-std/Cargo.toml -p kami -p sumi-ui -p sumi-gfx -p windowd -p windowtest --lib --tests -- -D warnings
cargo test --manifest-path apps/Edit/Cargo.toml
cargo test -p xtask --lib desktop
cargo test -p xtask --lib image::tests::desktop_editor_bundles -- --ignored
```

The first command passed 615 tests with two dispd capture generators
ignored. Edit passed 40 tests. The real bundle check built Edit for
both guest architectures. Strict Clippy passed. See `target/k4/`.

Use the same eight guest commands as K3. Local screenshot and run logs
are under `target/k4verify/`, with `-hd` on the large capture folders.
The graphical login logs are under `target/k4login/` in
`fixed-aarch64-small`, `fixed-aarch64-large`, `fixed-x86_64-small` and
`x86_64-large`. The latter build picked up the fix while queued.
The second session at lock used 1,867 and 1,887 frames on ARM.
The x86_64 HD reading of 1,959 frames is above the existing 1,920
warning threshold and below the 2,048 limit. It was 1,951 for K3.
See `target/k4login/mask/` for the greeter comparison.
The small x86_64 reading increased from 1,931 to 1,939, also in the
warning range. All four login runs passed. Keep the memory warning,
primary-only coverage, typography and 2× reflow on the K5 checklist.
