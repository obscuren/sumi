# Phase 9.5 — Sumi App Bundle, launch and permissions

15 December 2026 · [Graphical API](2026-12-14-sumi-phase9_1-graphical-api-design.md) §§4–6, 9 · [Lifecycle](2026-12-14-sumi-phase9_1a-application-lifecycle-design.md) §§3–4, 8, 10 · [Implementation plan](../plans/2026-12-15-sumi-phase9_5-bundles-launch-permissions.md)

## 1. Contract and deployment

Sumi App Bundle (SAB) is the human name. A bundle directory ends in
`.app`. An application is still an ordinary ELF program. Rust programs
use Sumi's standard library. The bundle describes discovery, launch and
requested authority. A shell program can open a window without installing
a bundle. A desktop extension is an application process with explicit
grants. It cannot load code into the compositor.

Implement `appd` as a user-space service. Give each service connection a
server-side session, issuer and grant ceiling. Only a trusted login authority
can establish the session's user, desktop generation and root view. Split
the app-facing launch and action interface from registration, installation,
policy administration, consent and window admission. Never give those
private endpoints to a child. The isolated desktop boot supplies the
session until 9.9. Its test issuer must be unavailable on the normal image.
Keep consoles, logs and exit paths independent of either desktop service.

The implementation must be usable without signing or a package manager.
System-wide installation still requires administrator approval. Publishing
a bundle requires no code execution or manifest-defined installation hooks.

## 2. Discovery and manifest

Enumerate immediate directory children of the session's system and user
application roots. A refresh produces one bounded, immutable catalogue.
Preserve the previous catalogue if enumeration fails, mark that origin
unavailable and revalidate on launch. Reject malformed entries individually
and expose their diagnostic without interpreting their names. Removal drops
the launcher entry, associations and outstanding launch authorisations.
Private state and documents have their own lifetime. Use explicit refresh
until Kura's watch and overflow handling are proven.

Use UTF-8 TOML in `app.toml`, with the [approved example](2026-12-14-sumi-phase9_1-graphical-api-design.md#41-sumi-app-bundle)
as a conformance input. The first schema is version 1. Reject duplicate
tables and keys, unknown versions and unknown behavioural fields. Limit
the source to 64 KiB, paths to 512 bytes, names to 128 bytes, explanations
to 512 bytes, each collection to 64 entries and each action to 16 arguments.
Bound the catalogue by both input size and entry count. Reject control
characters and bidirectional overrides in names shown in trusted UI.

| Table | Meaning |
|---|---|
| `application` | Required reverse-domain ID, display name, version and executable below `bin/`. Optional icon, category and schema version. |
| `lifecycle` | Default single instance, foreground lifetime. Explicit background and multiple-instance opt-ins. |
| `files` | Exact content types handled by this installation. A handler choice conveys only the selected object. |
| `permissions.essential`, `permissions.optional` | Stable capability names with developer explanations. Unknown essential access blocks launch with a diagnostic. Unknown optional access stays unavailable. |
| `actions.<name>` | Description, ordered argument types, result type and caller policy. The default result is unit and caller policy is private. |
| `resources`, `lib`, `help` directories | Data, approved private libraries and help. Treat every input as untrusted. |

A relative path has no absolute prefix, empty component, dot traversal,
backslash or control character. Reject links and special files that could
escape the approved tree. Never pass an icon or resource to a program
loader. Localised display names may change without changing identity.
When separate installations claim the same ID, expose both origins.
Do not silently redirect a file association, action or open instance.
An ambiguous unqualified request requires disambiguation.

## 3. Verified identity

Use the following independent names.

* Installation records are issued by the trusted service and scoped to a
  user and origin. Bind them to the manifest's stable ID and a digest over
  the exact approved code set. A path is a locator. A copied manifest
  cannot claim a record. A verified move retains continuity only when the
  service can prove it. Ambiguous moves require a new record.
* Code identity is a domain-separated BLAKE3 digest of canonical, sorted
  relative names and length-prefixed executable and library contents.
  Validate the manifest and retain its reviewed content separately.
  Keep display metadata outside decision keys. Widened grants require
  new consent. A changed unverified binary cannot inherit approvals.
* The running instance binds a generation and new job to the kernel
  stamp. The surface owner is the actual stamped process. Check all three
  levels on delivery, readiness, activation and cancellation.

Open approved code as immutable executable objects. Verify exactly those
objects and launch from the same handles. Reopening a path after review
would allow a race. Bind the dynamic loader and delayed library lookups
to a sealed runtime and the approved private set, with no writable search
path or ambient environment. Reject an unprovable load. Until the loader
can enforce this for an input, refuse elevated persistence for that input
and do not advertise verified execution. An immutable statically linked
program is the first end-to-end case.

## 4. Launch and dispatch

One serial owner reserves the instance before spawn. Its key is the
authenticated session plus installation. Tag every request with a unique
ID and expiry. Default to one instance including during startup. Queue
at most 32 pending requests per instance. Refuse excess work before
retaining handles. Limit system-wide use per user and per session. A
multi-instance launch creates a new instance on explicit user launch.
An explicit live target wins. Refuse ambiguous mutations.

The app processes will-finish and did-finish on the main thread, registers
its supported handlers and publishes ready. Readiness does not depend on
a window. Dispatch the initial typed request once, followed by queued
requests in acceptance order. Documents, URLs, actions, login and restore
suppress default untitled creation. A bare user launch creates the default
window or document only for the corresponding app type. A running launch
receives Reopen. A windowless app may stay windowless. Expose continuing
instances in the background list. Closing the last window exits by default.

A kernel process watch and peer closure retire the exact instance.
A failed start releases reservations, settles waiting callers and closes
undelivered handles. Distinguish cancellation before dispatch, handler
refusal, failure, expiry and uncertain completion after dispatch. Never
replay an uncertain mutation. An old instance cannot answer for a new one.
Lock or logout blocks new activity and invalidates outstanding intent.
An approved direct shell launch inherits its own file ceiling. Cross-console
launch requires explicit authorisation and an unlocked target session.
An interactive development grant has a visible, revocable session lifetime.

## 5. Consent and revocation

Normal use of the app's own windows, data, fonts, theme and ordinary tray
and notification features needs no dialog. A picker result or a paste
gesture authorises only that transfer. Validate declaration, scope, user
and caller ceiling before consulting remembered choices. Reject background
retries, invalid tokens and undeclared extras quietly.

Review outstanding essential access together on first interactive launch.
On first user-initiated optional use, review missing operations together.
Coalesce equivalent requests and rate-limit new reviews. Treat the
developer explanation as untrusted. Show the real grant, target, origin,
identity and consequence in system-written terms. Only `dispd` can display
and accept the trusted choice. Suspend ordinary seat routing, observers
and grabs. Losing the seat cancels consent. Drop held keys on return.
Bind the answer to the live review, generation, installation, scope and
reviewed code. Reject later or duplicate replies.

Allow once applies only to the intended launch or use. Remembered approvals
and denials are per user, installation, code and canonical capability scope.
A denial applies across explanation and feature renames. A verified update
retains unchanged decisions and removes obsolete rights. Review a new
scope separately. Cancellation grants nothing. Store decisions under the
broker's own storage, with versioning, bounded validation, durable replace
and success acknowledgement. On failure expose the error and withhold
unverified access. Provide list, review and reset before Settings exists.
Revocation intersects existing live grants at each enforcing service.
Invalidate derived streams, hotkeys and tokens before reporting completion.
Already copied bytes cannot be recalled. Offer a restart for transferred
raw handles that cannot be revoked.

## 6. Files and actions

Build an explicit namespace per launch. Default access is read-only verified
resources and runtime, per-installation private state, isolated scratch and
selected connections. No ambient home, shared writable executable path,
raw devices or administrative handles. Check all inherited handles, session
and terminal flags, standard streams, environment, cwd and helpers. Whole
home and traditional access are separate explicit grants under ordinary
user permissions. Neither enables desktop privileges.

The trusted picker opens under the user identity. Transfer only the selected
object with the requested rights. Constrain directory operations on each
request. Broker operations that cannot be safely delegated. Hold new Save As
content in staging and publish only to the confirmed destination, with a
fresh replacement check. Cancel leaves the original unchanged. Do not retain
a selection by pathname across Kura restart. Withhold access on an uncertain
object, parent, rebind or scope.

I2 names a typed action with explicit caller rules, argument and result
schemas and request identity. Check discovery and invocation separately at
the broker and recheck at the receiver. A displayed command does not export
an action. No shell interpolation, synthetic user intent or path-based
delegation. The `app` tool uses this interface for running instances,
activation, explicit sends and quit. Keep I3 unadvertised until each object
and stream permission is implemented.

## 7. Evidence

Use 9.1 G2–G6, G9 and G11 and 9.1a L1–L3 and the action, cancellation
and abnormal termination cases. Require independent app jobs, replacement
between review and start, silent repeat launch, silent denial, live scope
reduction, a selected file without sibling access and a recoverable broker
restart. A host policy test cannot establish kernel or storage isolation.
Keep each unavailable integration path listed explicitly until a guest test
passes. The master plan assigns the final picker UI to 9.7, shell to 9.8
and login persistence and direct terminal launches to 9.9.
