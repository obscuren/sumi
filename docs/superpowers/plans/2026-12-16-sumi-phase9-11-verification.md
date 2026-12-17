# Phase 9.11 desktop verification, 16 December 2026

[Plan](2026-12-16-sumi-phase9-11-desktop-plan.md) ·
[Design](../specs/2026-12-16-sumi-phase9-11-desktop-design.md) ·
[Operator guide](../../desktop.md)

## Combined desktop checks on 17 December

The Phase 9.11 worktree advanced to main `5cc9875c`, including Kura
through `1ce004d4` and Stage 1 graphics through `43c35858`. The first
desktop fixes are in `8d4ea4dd`. These development checks used TCG,
four CPUs, one 1280×800 output and disposable images. The log names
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
The slowdown remains open. Host contention from outside this checkout
was uncontrolled.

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
| G3 | Live overlay revocation | Installed geometry-only client privacy |
| G4 | Grouped denial, scoped reset, reboot, Allow once and replacement during review | Storage faults and executable replacement |
| G5 | Scoped single-file open and copy | Sibling escape and remembered access replacement |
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
| L11 | Fault and restart scripts | Compositor failure during deferred close |
| M1 | Guest text range, multi-selected file tree and inactive tab | Repeat on combined display |
| M2 | Shift+F10, keyboard selection and host layout tests | Guest composition and accessibility |
| M3 | Command routing and stale choices | Live access removal during popup |
| M4 | Local edges, two scales and nested scrolling | Compositor and exhausted dialog slots |
| M5 | Dismissal over a live toolbar button and logout | Lock, parent death and protected prompts with popup |
| M6 | Launcher inspection, host task, pin and tray tests | Favourites, frame, task and dead tray owner |
