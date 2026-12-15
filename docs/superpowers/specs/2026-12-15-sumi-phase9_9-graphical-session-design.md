# Phase 9.9 — Graphical session and Suzuri

[Implementation plan](../plans/2026-12-15-sumi-phase9_9-graphical-session.md) ·
[Master plan](../plans/2026-12-14-sumi-phase9-desktop-master.md) ·
[Application lifecycle](2026-12-14-sumi-phase9_1a-application-lifecycle-design.md)

## 1. User experience

An authenticated user can start Fude in a terminal window, launch a
graphical executable from the prompt, switch back to a console, lock and
log out. The same account can use different screens without sharing
authority. Suzuri is the first end-user desktop program. The shell
programs are separate clients. The editor, reader and galleries remain
on the test image. Files, Settings and Notes belong to Phase 10.

The service modes are off, on first F6 and at boot. In the first mode
F6 never takes a console away. In the second the display service requests
a supervised start and switches only when registration and trusted login
are ready. At boot is the intended release default once the storage and
recovery checks pass. Respect the existing log override and Esc. Show
only progress that corresponds to a completed step. Failure returns to a
working text screen and makes diagnostics available on F12.

## 2. Authentication and authority

The greeter looks like a small window on the system background. Its
pixels and exclusive input belong to `dispd`. Draw the machine name,
user and password fields, Log in, the console shortcut hint and the
trusted indicator. Lock fixes the account. Never expose the password
through a window surface, clipboard, log, action, observer, accessibility
tree, screenshot or session record. Clear secret buffers on submission,
cancellation, failed verification, device loss and switching away.
Keep the existing account verification and backoff in the login path.
A system action uses a deliberate trusted confirmation and the existing
one-action administrative grant.

Only `logind` can establish a graphical login. Bind its verification,
identity probe, session job and account recheck to the same attempt.
Use a fresh nonzero session generation. Never infer a session from a UID.
The display, window server and session broker have separate lifetimes.
Issue separate narrowly scoped startup channels for each shell role.
The terminal, its shell, a direct child and a bundle have distinct
requirements. The shell needs ordinary user filesystem access. A bundle
starts from verified code with a restricted view. Keep the display
device, raw disk, login credentials, private policy storage, admission
and issuer handles out of both.

Lock disables input, offers, observers, new launches, actions and
sensitive operations before showing the unlock form. Unlock requires
the same verified account and fresh seat epoch. Invalidate held keys,
gestures and outstanding reviews. A new login must never inherit an
old grant, session channel, child, tray entry or display identifier.
On compositor loss discard the generation and leave the consoles
available. On broker or login owner loss terminate the session subtree
and reclaim the display before starting a replacement.

## 3. Ending a session

Use one coordinator per login. An attempt has a monotonically increasing
number, a reason and a fixed set of live participants. Authenticate every
reply by connection, instance and session. Serialize prepare with launch
admission. Participants may be pending, ready or unwilling. Keep all
windows and data live during prepare. A prepared document must remain
at its saved revision or withdraw readiness before mutation. A cancelled
participant aborts the transaction for everyone. Invalidate old tokens
before admitting new work. A completed save survives cancellation.

Commit exactly once after all remaining participants are ready. A hung
participant stays visible as a blocker. A timeout alone cannot approve
data loss. An explicit trusted force decision may bypass the wait.
On commit revoke access, give final callbacks a bounded interval, then
end and drain the whole job. A vanished participant cannot be replaced
by a new incarnation in the same attempt. Abort and commit both invalidate
late decisions.

## 4. Restoration

Use bounded versioned checkpoints in private per-user storage, with
write, sync, rename and directory sync. Reopen is opt-in. Admit only
applications with a current verified installation and compatible state.
Revalidate document references and all current permissions. Ignore
invalid data, stale roles, absent origins and corrupt checkpoints.
Explicit opens take priority. Preserve normal geometry and workspace
by role, clamped to current displays. Exclude grants, tokens, channels,
passwords, launch arguments and terminal commands. Suppress repeated
failures. Draft recovery is independent of session reopen.

## 5. Terminal and direct execution

One Suzuri window hosts one Fude session. Reuse `sumi-term` and the
existing console job protocol for terminal state, modes, output,
foreground ownership, resize and interruption. Keep physical keys
separate from committed text. Ctrl+C reaches the foreground job.
Copy and paste require a real gesture and the session exchange.
Keep selected text and scrollback within bounded storage. Resizing
must reflow the grid and notify the foreground program once per change.

A foreground pixel borrower gets a bounded buffer and input routed by
Suzuri inside the client area. Preserve aspect ratio, centre unused
space and use integer scaling where possible. Retain the text grid
during the loan. A reserved escape, job exit, channel loss or timeout
reclaims the loan independently of the borrower. Never lend a real
display or the terminal's window endpoint.

Direct execution uses a single-use brokered window admission with
the actual child stamp. Inherit only the intended user view and
terminal context. A console requires explicit authority to target F6.
Super+Enter selects verified Suzuri. A typed command requires a separate
deliberate action. A label must never become a shell command.
Tab in Programs starts a separate empty command draft. Enter opens it
for review in Fude. The user can edit, cancel or press Enter to submit.
The initial keyboard layout supports printable ASCII drafts up to 128
bytes. Pass them once through a private channel into the line editor.

## 6. Interoperation and release

Provide the [minimal C window, event, frame and callback surface](2026-12-15-sumi-phase9_9-c-window-abi.md) from
9.1a alongside Rust. Use sized versioned callback tables, safe defaults
for absent entries, one reader per endpoint, bounded event queues and
explicit lease ownership. Keep synthetic commands distinct from input.
Compare C and Rust lifecycle traces after real builds and launches.

The normal image requires verified sealed code, restricted views,
private storage, recovery and the console startup reserves. Never move
an isolated issuer, temporary identity or test capability into that
image. Record missing dependencies and verify independent paths on
disposable images in the meantime.
