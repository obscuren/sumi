# Phase 9.1a — Application framework, lifecycle and event model

**14 December 2026 · Design only · Product decisions A–J approved by the owner**

Opening a document in Notes should reach the same document handler whether
Notes is stopped, starting or running. A user who selects a file should see
that file once, with no stray untitled window. This specification gives the
launcher, client libraries and application a shared contract for that case
and for the rest of the application's lifetime.

This extends the [9.1 graphical API](2026-12-14-sumi-phase9_1-graphical-api-design.md),
particularly §§3–6 and §§8–10. Its authority, presentation, session and
compatibility rules continue to apply. The [Phase 9 master plan](../plans/2026-12-14-sumi-phase9-desktop-master.md)
assigns implementation and evidence. The Sumi App Bundle (SAB) design in 9.5
will define how installed programs declare their needs.

**Status.** Section 1 records the decisions. Sections 2–12 specify the proposed
behaviour that implements them. Ordering, defaults, failure semantics and traces
are reviewable together before implementation. Names, Rust and C signatures,
storage layouts and process boundaries are illustrative. No API ships or gains
a stable ABI by appearing here.

## 1. Decisions

| ID | Owner decision |
|---|---|
| A3 | Offer standard delegates and an explicit low-level event loop over the same contract. |
| B | Use a first responder, key and main windows, a responder chain and automatic command validation. |
| C | Provide an optional document framework. Build out the full experience with Notes in Phase 10. |
| D3 | Default to one instance per verified installed app and graphical session. Allow an app to opt into multiple instances. |
| E | Closing the last ordinary window normally exits. Only authorised, discoverable background apps may remain. |
| F3 | Remember window geometry automatically. Offer session restoration by user preference and support document recovery separately. |
| G | Provide typed, application-local notifications. |
| H | Serialise standard UI callbacks on the main thread. Supply worker execution and main-thread completion delivery. |
| I3 | Give Fude and authorised clients typed actions first, then explicit objects, properties and observable events. |
| J | All installed Sumi applications participate, including tray-only, windowless and background utilities. Ordinary command-line programs remain independent. |

## 2. Objects, ownership and boundaries

| Object | Owner and lifetime |
|---|---|
| Bundle | An installation and its resources. Verified identity scopes persistent policy. Its manifest describes possibilities and preferences. |
| Instance | One running application, registered with the session launcher. One main application endpoint accepts requests for the instance. |
| Process | A kernel execution identity. Helpers can own windows or do work under the instance's app job. A helper gains no right to impersonate its parent. |
| Window | A live, independently closable surface controlled by its stamped process. A window ID is valid only for its desktop generation. |
| Document | An optional model with content, revision and authorised storage. Several windows may display one document. |
| Responder | A live target for commands within an application. Its lifetime can be shorter than its window's. |

The launcher (proposed `appd`) owns instance registration, launch requests and
caller policy. `windowd` owns authoritative window state, focus and presentation.
`logind` coordinates session lifetime. `dispd` retains protected input and display
authority. The application owns its models and decides how to present work.

A launcher-created instance gets its own app job. A bare `./hello` launched by
Suzuri can initialise the framework without a bundle. It receives a local
application context and keeps the shell's job accounting and narrowed view.
Never treat the shell job ID as a unique installed identity for its children.
Direct executions are independent unless they explicitly use the launcher.
Closing one must leave the shell and sibling programs alive.

Proposed library split:

- `sumi-app` owns lifecycle, typed requests, dispatch, workers, notifications,
  restoration hooks and action registration. It can run without a surface.
- `sumi-window` supplies the 9.1 window transport, surface events and frames.
  Its event source can feed the application dispatcher or a custom loop.
- `sumi-gfx` draws pixels. `sumi-ui` supplies standard responders, commands,
  widgets and layout. Neither is required to receive an application action.
- `sumi-document` adds document commands and persistence above these contracts.

The SAB design owns declaration syntax, associations, executable validation
and install/update rules. Runtime registration can narrow the declared feature
set. Declaring a capability or handler never confers authority.

## 3. Event delivery contract

### 3.1 One dispatcher

The main thread owns the UI objects of its process. A standard application
implements optional delegates. A low-level client drives the same dispatcher
by polling or waiting, handles events explicitly and invokes the default for
unhandled events. Each event has one dispatch owner. Do not run both delivery
paths for the same event. A game may skip widgets and still receive quit,
permission, disconnect and frame events.

1. Wait on ready IPC endpoints, timers, file watches, frame events or worker
   completions. A posted completion wakes a sleeping loop.
2. Take a bounded, fair batch. Preserve ordering within each endpoint and use
   request IDs, revisions and configuration serials across streams. There is
   no global ordering between independent processes.
3. Validate source, generation, destination and payload. Dispatch a complete
   transition on the main thread. Queue resulting events for later delivery.
   Never nest the event loop to wait for a dialog, IPC response or save.
4. Drain a bounded amount of deferred work. Coalesce invalidation, perform
   layout and draw when presentation permits. Continue servicing requests,
   timers and worker results even while hidden. Answer liveness probes from
   this loop so a stuck interface remains detectable.

A callback can synchronously ask local, side-effect-free questions such as
command validation. Mutating a window during a callback schedules the next
transition. No second mutable delegate invocation occurs on the same stack.
A removed target invalidates pending work addressed to it. Drop stale results
and release carried resources. Never silently redirect them to another window.

Workers receive owned inputs and cancellation signals. They post an owned
result to the main thread with an instance and target generation. A worker
must never mutate a widget or keep a borrowed event pointer. Bound queues
per instance. Coalesce redundant motion or invalidation, preserve input edges,
replies and releases, and report overload or disconnect an irrecoverable peer.

### 3.2 Signals, requests and ownership

| Delivery | Sender → recipient | Completion |
|---|---|---|
| Lifecycle observation | Framework → application or window delegate | Ordered notification. Missing callback does nothing. |
| Open, reopen, URL or action | Launcher → application endpoint | One correlated result, including declined, failed or deferred work. |
| Focus, input, configure and presentation | `windowd` → owning window or focused target | Follow 9.1 serial, frame and input rules. An input event alone cannot authorise an unrelated operation. |
| Command | Local dispatcher → selected responder | Resolve once and report handled, disabled or unsupported. |
| Close or quit | Window control, app or session coordinator → appropriate delegate | Allow, cancel or defer under §8. |
| Change notification | Local producer → subscribers | Informational, no vote or grant. |

A launch or action request carries a session-scoped ID, kind, authenticated
origin, typed payload, selected handles and optional single-use activation
token. The broker supplies identity. App-supplied names and URLs carry no
authority. Reject an unrecognised kind explicitly. Deliver callbacks only after
the required authorisation and validation.

The dispatcher owns received handles until explicitly taken. A callback may
claim an owned document connection or move it into deferred work. On return
close every unclaimed connection. A deferred request owns its remaining
inputs and one completion token. Completion, cancellation or invalidation
consumes the token exactly once. Discard late replies and close unused handles.
An expired token cannot approve a later request. Cancelling a wait cannot
undo a completed external side effect.

Use bounded registration and reply waits. Distinguish refusal before delivery
from unknown completion after delivery. Deduplicate live request IDs within
the instance. If a target dies after a possibly mutating call, report uncertain
completion. Never automatically repeat it in a new instance.

## 4. Launch, activation and reopening

### 4.1 States and readiness

The instance moves through **created → launching → ready → preparing to quit
→ terminating → ended**. An aborted quit returns it to ready. A crash can
end any state. Ready includes instances with no windows. Activation, visible
area, lock state and display connection vary independently of readiness.

Serialise lookup and reservation by session and verified identity for the
single-instance default. While starting, queue accepted requests in arrival
order within a bounded queue. Refuse excess work as busy. Only a registered,
ready instance may take a request. Route multi-instance requests to an
explicit target when supplied. For a new untargeted user launch, honour the
declared new-instance preference. Require disambiguation for an external
mutation with multiple possible targets.

1. The launcher supplies startup context, including the initial reason and
   whether a specific request is pending. Reasons include user launch,
   documents, URL, action, login, restore and direct command line.
2. Invoke `will_finish_launching(context)` once when the authorised application
   connection is usable. Load preferences and prepare application state.
3. Invoke `did_finish_launching(context)` once after initial setup. Register
   handlers before returning. A simple window app may show its initial window
   here. A document app leaves document creation to request dispatch.
4. Publish readiness only after both hooks return successfully. Dispatch
   the initial request once, followed by queued requests. The launch reason
   describes the request. Reading it never consumes or executes that request.
5. Apply focus changes only when granted by `windowd`. A background operation
   may complete without activation. Startup failure releases the reservation
   and reports failures to waiting callers.

### 4.2 Application handlers and defaults

| Callback | Payload and default when omitted |
|---|---|
| `will_finish_launching`, `did_finish_launching` | Launch context. No operation. |
| `new_document` | Explicit New or initial empty launch of a document app. Document framework creates an untitled model. Unsupported without a handler or document provider. |
| `open_documents` | Ordered selected connections, modes and display metadata. Return per-item outcomes. Unsupported items close cleanly. |
| `open_url` | Validated URI and caller context. Reject unhandled schemes. A file URI grants no file handle. |
| `reopen` | Existing instance launched without a payload. Request activation of its most recent suitable window or use its registered window factory. Document apps may create a document when none exists. Windowless apps stay windowless. |
| `will_become_active`, `did_become_active`, `will_resign_active`, `did_resign_active` | Old and new activation state. Observe the transition without veto. |
| `visibility_changed` | Aggregate visible-window change. Ignore by default. Per-surface frame suppression still applies. |
| `session_locked`, `session_unlocked` | Session state from the trusted path. No application approval required. |
| `theme_changed`, `locale_changed`, `displays_changed` | New revision or output snapshot. Toolkit updates defaults and invalidates affected layout. |
| `permissions_changed` | Changed scopes and current revision. Service enforcement takes effect even if the callback never runs. |
| `memory_pressure` | Pressure level. Framework releases disposable caches. Optional app hook may release more. |
| `desktop_disconnected` | Lost generation and reason. Invalidate windows, frame leases and input state. See §9. |
| `last_window_closed`, `should_terminate`, `will_terminate` | Last-window policy, decision and final cleanup respectively. See §8. |

### 4.3 Required launch traces

| Situation | Observable order and result |
|---|---|
| Notes stopped, user opens A | Both launch hooks → ready → `open_documents(A)` → display A. No New or Reopen. |
| B arrives while Notes starts for A | One startup, one handler delivery per request in acceptance order. Async loads may complete separately. |
| C arrives while running | Same `open_documents(C)` handler. No launch callback repeats. |
| Start Notes without a file, then open A | Both hooks → ready → one `new_document` → later `open_documents(A)`. The provider may reuse a pristine untitled view. |
| Launch running Notes from the bar | `reopen`. Bring forward a suitable window under normal focus policy. |
| Login item, action-only launch or session restore | Deliver its specific work. Never synthesize an empty document or steal focus. |
| Open fails, is cancelled or lacks access | Report that outcome. Never turn a failed open into New or silently widen authority. |

An app already active receives no duplicate activation pair. A request to
open data and a request to bring the app forward have distinct outcomes.

## 5. Window lifecycle and focus

The **active application** receives normal keyboard interaction. Its **key
window** receives keyboard input. Its **main window** provides the principal
document or workspace context. The **first responder** is the focused target
within the key window. A colour inspector can be key while the image it edits
remains main. A tray-only app can have none of these roles.

| Window callback | Trigger and payload |
|---|---|
| `did_open` | First accepted mapping of a new window. Creation failure produces an error instead. |
| `did_become_key`, `did_resign_key` | Acquisition or loss of keyboard focus. A main window change need not change keyboard focus. |
| `did_move`, `did_resize`, `scale_changed` | Effective origin, logical content size or integer scale. Deliver the coherent configuration before drawing at its new size. |
| `state_changed`, `visibility_changed` | Effective window state and visible, obscured or hidden status. |
| `should_close` | Reason and closable target. Default is allow after any document-level checks. |
| `will_close` | Closing committed. The target still exists for final local cleanup. |
| `did_close` | Window removed. Deliver its former ID only. No drawing or input is possible. |

Window observations default to no operation. Standard layout, resource
retirement and input cancellation happen independently of observation.

**Ordering within one process.** On activation call `will_become_active`,
update active and key state, deliver `did_become_key` if applicable, then
`did_become_active` before ordinary keyboard dispatch. On deactivation call
`will_resign_active`, cancel composition and grabs, deliver `did_resign_key`
if needed, then `did_resign_active`. The “will” hooks describe the local state
transition after the system decision. No other process waits for them.
Moving focus between windows of one app sends only the key transition.
Changing the first responder within a window changes neither app nor key state.

Switching away from F6 cancels input, resigns active focus and suspends
presentation. It does not lock the session or quit the app. A minimised window
can stop drawing while a sibling remains visible. On return refresh modifiers,
visibility and focus from authoritative state, invalidate stale content and
offer a frame. Never replay keys held across a switch.

## 6. Commands and the responder chain

A command has a stable ID, argument schema, label, optional shortcut and
presentation state. Start with New, Open, Save, Save As, Close, Quit, Undo,
Redo, Cut, Copy, Paste, Select All, Find, Print and Preferences. Custom IDs
are namespaced. Resolve a command against the context in which it was invoked.

1. For a normal key or menu action start at the first responder, walk its
   widget ancestors and document controller, then the key window delegate.
2. If the key window is an auxiliary panel, continue to its associated main
   window's document and delegate when the command permits. Respect modal
   boundaries. Skip duplicate targets and reject cycles.
3. Continue to the application delegate and finally the framework default.
   A context menu can start at the clicked target. Opening a menu preserves
   the originating context. An explicitly addressed action stays within its
   authorised target and cannot fall through to an unrelated document.

Validation is side-effect-free. **Unsupported** continues the search.
**Disabled** stops and disables the command. **Enabled** selects that target.
Menus, buttons, shortcuts and the palette share the result. Revalidate at
execution after focus, selection, permission or document changes. If a target
disappears, cancel a bound command. Once a handler accepts it, failure or
deferral never causes a second handler to execute the same command.

**Example.** In Files, Copy targets selected address text, selected files or
the embedded terminal's selection according to focus. If a text field owns
Copy but has no selection, Copy is disabled. It cannot accidentally copy the
file list. Save invoked from a colour panel can reach the main document when
the panel has no Save handler. An exported Save must additionally pass §10.

## 7. Optional documents

A document provider supplies creation, reading, writing and view construction.
The framework tracks model identity, authorised connection, revision, last
saved revision, views and pending work. A view can close while another remains.
Only closing the last view or retiring the model needs a shared dirty check.

- Open through the selected handle. A failed parse leaves an existing model
  intact. Display a meaningful error for each failed item in a batch.
- New starts untitled. Save uses existing write authority or invokes the
  trusted picker. Save As adopts the new identity only after a successful
  write and commit. Picker cancellation or failure preserves the old binding.
- Save revision N from an owned snapshot. If editing reaches N+1 while the
  write runs, success records N and leaves the document modified. Check
  external changes before replacement. Never silently overwrite a conflict.
- Coordinate modified indicators, titles, recent items, revert, recovery and
  standard commands. A recent entry cannot reopen a document without valid
  authority. Use the broker for scoped replacement under 9.1 §5.3.
- Where Kura exposes authorised history, browse a historical revision read-only
  and restore through a deliberate save. A historical reference cannot extend
  current access. Report unsupported history cleanly.

The Phase 9 editor fixture proves these lifecycle boundaries with a small
provider. The general-purpose `sumi-document` implementation, recent items,
recovery UI and version browsing belong with Notes in Phase 10.

## 8. Close, quit, logout and shutdown

### 8.1 Decision protocol

`Allow` means the participant is ready. `Cancel` rejects the current attempt.
`Defer` returns a scoped, single-use token so the normal loop can continue
while the user answers or a worker saves. Never treat a deadline, lost reply
or failed save as permission to discard changes. Merge repeated attempts on
the same target, preserve their outcomes and invalidate superseded tokens.

**Close one window.** Route a polite request through `should_close` and any
shared document checks. On cancellation keep the window. On approval deliver
`will_close`, retire focus and children, destroy the surface and deliver
`did_close`. Count ordinary top-level windows only. Closing the final one
produces `last_window_closed` once. By default request quit. An app with an
approved visible background presence may elect to stay running. An app
launched without windows does not get a fictional last close. A transient
action-only instance finishes its work and exits unless authorised to remain.

If the last window has already closed and the app cancels its own quit, it
must restore a usable window or meet the visible background policy. An app
that needs to keep the current window open should defer the close before
committing it.

**Quit one application.** Collect a single `should_terminate(reason)` decision
including all affected windows and unsaved models. Default to allow after
those checks. Share any pending save decision. Never prompt for the same
revision twice during one attempt. On cancel abandon the attempt. On commit
send `will_terminate` once, close surviving windows without another vote,
release resources and exit. Suppress recursive last-window quit requests.
No application can veto a committed quit.

### 8.2 Session-wide two-stage termination

| Stage | Coordinator | Application |
|---|---|---|
| Prepare | Start a transaction for logout or shutdown and ask participating instances to prepare. Gate conflicting launches. | Gather local decisions. Keep windows and work alive. Answer ready, cancelled or pending. |
| Wait | Show outstanding blockers. Allow wait, cancel or explicit force under session policy. | Finish saves or resolve deferred prompts. Protect prepared revisions against new edits or withdraw readiness before mutation. |
| Abort | On cancellation release the transaction, notify prepared participants and resume launches. | Return to ready. Retain work, windows and grants. Invalidate tokens. A completed save stays saved. |
| Commit | After all are ready, or an explicit authorised force, stop new work and commit once. | Run bounded final cleanup where possible. No further save dialog or cancellation. |

For each transaction, call `should_terminate(reason, attempt)` in prepare.
Resolve an abort with `termination_cancelled(attempt)` on surviving participants
that entered prepare. Its default clears pending termination state. Commit
runs the same final sequence as an approved app quit without another vote.
Correlate every reply with the session generation and attempt.

Readiness must remain valid through the coordinator's commit decision. One
simple implementation freezes edits to prepared models until abort or commit.
Record a pending Discard choice without destroying unsaved data during prepare.
If Notes is ready but Pixel Editor cancels, Notes remains open. On commit the
session owner revokes grants and ends remaining jobs even when clients hang.
An ordinary background preference cannot keep a session alive after commit.

## 9. Restoration and abnormal endings

| Mechanism | Policy and storage |
|---|---|
| Window geometry | Automatically remember normal bounds, state and workspace by user, verified application and stable window role. Clamp to current work areas and scales. Exclude transient dialogs, popups and protected surfaces. |
| Session restoration | User preference controls reopening eligible apps and documents at login. Supply a versioned state reader before restore requests. Restore internal state such as sidebar width and tab selection through optional `restore_state` and `save_state` hooks. |
| Document recovery | Keep bounded private recovery snapshots of unsaved revisions independently of session restoration. Offer recovery after a crash. Keep the original unchanged until the user saves. |

Persist bounded, versioned data in private storage. Save at safe checkpoints,
not solely at shutdown. Ignore incompatible or corrupt state and start clean.
Deduplicate restored and explicitly opened documents by verified identity.
Explicit user requests take priority. Restore only with current authority.
Never persist live handles, activation tokens, secrets or executable shell
commands. Reauthorise missing access through a deliberate user action. Do
not replay arbitrary terminal commands or repeatedly relaunch a crashing app.

When `windowd` dies, invalidate the old generation, cancel grabs and pending
presentation, then send `desktop_disconnected` if the client remains alive.
Loss of windows through disconnection is not a last-window close. Preserve
models for authorised reconnection or recovery. A process crash, forced kill
or power loss may deliver no callback at all. The launcher, window service
and session owner clean up dead registrations, surfaces, jobs and grants
independently. Never rely on `will_terminate` for correctness.

## 10. Notifications, actions and scripting

| Mechanism | Recipient | Example |
|---|---|---|
| Delegate | One lifecycle participant | May this window close? |
| Command | One validated responder | Save the current document |
| Local notification | Interested in-process observers | Selection changed |
| Desktop notification | User through the session notification service | Download complete |
| Scripting request or subscription | Explicitly authorised external caller | Pause playback or observe track changes |

**Typed local notification centre.** Publish immutable typed values such as
`SelectionChanged`, `DocumentSaved` and `PlaybackChanged`. Deliver on the main
thread after the originating transition, never during a partially applied
mutation. A subscription returns a lifetime token. Removal or target destruction
prevents further delivery. Observers registered during delivery start with the
next event. Queue observer-generated events for a later turn. Coalesce only
declared replaceable state. Notifications cannot vote, grant rights or implicitly
cross a process boundary. Helpers use explicit IPC.

**First delivery, I2.** A named action has typed arguments, a typed result,
a caller policy and a request ID. The broker checks discovery and invocation.
The receiver validates the payload and target again. Exporting an action may
map it to a local command within the caller's authority. Merely having a menu
item never publishes an action. Sensitive user intent cannot be manufactured
by scripting. Follow 9.1 §9.1 for result reporting and uncertain completion.

**Approved expansion, I3.** Publish selected objects, readable or writable
properties and observable changes. Discover, enumerate, read, write, invoke
and subscribe are independently controlled. Scope opaque object references
to the exporting instance and caller. A restarted app cannot reuse obsolete
references. Recheck access on each operation, filter updates before queuing,
and stop streams on revocation or logout. Bound subscriptions and signal
resynchronisation on overflow. Avoid exporting secrets or raw UI trees.

Illustrative Fude calls, subject to the receiver's explicit exports:

    app send Player pause
    app get Player current-track
    app set Player volume 50
    app list Notes documents
    app get Notes document/1/title
    app watch Player playback-state

The object reference in the fifth command represents a prior authorised
lookup. A guessed integer carries no authority. The property and observation
operations are later work. Clients discover support before attempting them.

## 11. Equivalent developer entry points

These sketches describe the same program. Each opens one ordinary window
when ready, relies on the default close policy and exits after the last close.
They illustrate proposed APIs and do not require a bundle.

### Rust

```rust
#[derive(Default)]
struct Hello;

impl ApplicationDelegate for Hello {
    fn did_finish_launching(&mut self, app: &Application) {
        app.window().title("Hello").size(400, 200).show();
    }
}

fn main() {
    Application::run(Hello);
}
```

### C

```c
#include <sumi/application.h>
#include <sumi/window.h>

static void ready(SumiApplication *app, void *context) {
    sumi_window_show(sumi_window_create(app, "Hello", 400, 200));
}

int main(void) {
    SumiApplicationDelegate delegate = {
        .size = sizeof(SumiApplicationDelegate),
        .version = SUMI_DELEGATE_V1,
        .did_finish_launching = ready,
    };
    return sumi_application_run(&delegate, NULL);
}
```

Rust delegates use default methods. C uses a versioned, size-checked table,
opaque handles and an application-owned context valid through dispatch.
Read only complete fields inside the supplied size. Missing or null callbacks
use identical defaults. Reject incompatible major versions before dispatch.
Document borrowed versus owned values and provide explicit take, release
and completion operations. No unwinding crosses the C boundary.

**Explicit loop equivalent.** Initialise the connection, poll or wait for
the next event, create the same window on launch completion and pass other
events through default dispatch until ended. An external loop must drain
ready work, respect wakeups, answer required requests and retire frames.
Neither binding requires a nested event loop or a widget dependency.

## 12. Conformance traces

Future checks below supplement G1–G12. Run the same scripted inputs through
both dispatch paths. Compare ordered events, outcomes, target IDs and owned
resource counts. Record no secret payloads. Stage assignments are in the
master plan.

| Trace | Required observation |
|---|---|
| L1 Dispatch | Rust and C Hello and an explicit-loop client each launch once, display one window and exit once. A shorter C table uses defaults without reading past its end. |
| L2 Instances | Exercise every §4.3 row, simultaneous opens, failed startup, explicit multi-instance routing and direct siblings in one shell job. No unintended blank window, duplicate handler or leaked connection. |
| L3 Focus | Move focus into an inspector, switch away from F6, lock and return. Observe distinct key, main, active and visibility events. No stale key or duplicated activation. |
| L4 Commands | Repeat Copy across Files targets and Save across input sources. Distinguish unsupported, disabled and vanished targets. Deny an unexported external command. |
| L5 Dispatch safety | Complete worker work while hidden, remove an observer during delivery, post from a callback and destroy the target before completion. No reentry, worker UI mutation or late target use. |
| L6 Close | Close two views of a dirty document, defer, cancel and retry. Reject a late token. Count one decision per revision per attempt. Verify last-window exit, visible background and tray-only paths. |
| L7 Session termination | Prepare two apps, leave a save pending, then cancel in one. Both retain work. Repeat to commit and force a hung participant. Never depend on its cleanup hook. |
| L8 Restoration | Change scale and remove an output. Reopen with restoration off and on. Reject expired access, malformed state, a crash loop and terminal command replay. Recover a draft without overwriting its original. |
| L9 Scripting | Check typed action results and no replay after uncertain completion. With I3 test filtered discovery, denied writes, overflow, object death and revocation during a watch. |
| L10 Documents | Open multiple items with one refusal, cancel Save As, fail a write and edit during save. Preserve the correct dirty revision. With the full provider verify revert, recovery and Kura history rights. |
| L11 Failure | Crash the compositor during a deferred close, invalidate old window tokens, preserve the model and reject stale IDs. Kill the app without callbacks and check service-owned cleanup. |
