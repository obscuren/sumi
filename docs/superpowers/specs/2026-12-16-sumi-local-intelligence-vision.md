# Local intelligence in Sumi

16 December 2026 · Product vision · Implementation follows network integration

Sumi should understand what the user means by “this” and act across apps
without requiring a cloud account. The desktop remains fully usable with
no model installed. Kokoro is the proposed default name. Model choice, compute backend,
service boundaries and public APIs remain open.

## Preferred design — push-down runner with optional pop-out

**Update, 23 December 2026:** the layout is now that of
[mockup 23](2026-12-06-desktop-mockups/23-kokoro-points.html). See the
[assistant design](2026-12-23-assistant-design.md), §4.5. Where they differ, the newer one applies.

[Open mockup 21](2026-12-06-desktop-mockups/21-kokoro-desktop.html)
or [jump to the conversation](2026-12-06-desktop-mockups/21-kokoro-desktop.html#chat).
This is the interaction reference for the local intelligence milestone.
The desktop slides down to reveal Kokoro beneath its top edge. While
docked, Kokoro reserves space so the user can keep editing and see the
conversation without covering the work. Use Sumi’s existing typography,
controls and window frames, with a subtle shadow cast by the desktop.

### Three docked states

| State | Behaviour |
| --- | --- |
| Closed | The desktop uses its full height. The grip and label disappear. Super+Space or a drag from the top edge reveals the runner. |
| Runner | One field handles app names and questions. Enter opens a matching app such as Terminal. Continue typing “Terminal build failed, why?” and Enter asks Kokoro. Show the pending action and context before submission. |
| Conversation | A question expands the runner. Keep the input just above the draggable edge. New replies push earlier turns upward. Drag to resize the split or choose Fold to return to the runner. |

Escape hides the conversation. Super+Space resumes it. New clears the
thread. Keep app matching local and deterministic. Only submit context
when the user asks. This extends the current programs-only launcher after
network integration.

### Pop out and dock

**Pop out** moves the whole conversation into a normal Sumi window and
restores the full desktop height. The window can be moved, resized,
minimized and restored from the desktop bar. **Dock** returns it to the
previous split. Both layouts share one thread, including its sources,
history, pending action previews and unsent draft. Changing layout or
focus preserves the original targets. Recheck grants on every turn and
discard session context on logout.

To review the interaction, open the Rust example, ask why the build failed
and request the suggested change. Type a follow-up without sending it.
Pop out, resize, minimize, restore and dock. Check that the draft, code
preview and split survive. The build and replies are simulated. The state
shortcuts in the bottom bar are mockup controls.

Earlier explorations of [launcher routing](2026-12-06-desktop-mockups/19-kokoro.html)
and [alternative layouts](2026-12-06-desktop-mockups/20-kokoro-conversation.html)
remain available for design history.

## Personalizing the assistant

Open **Settings** from the [desktop conversation](2026-12-06-desktop-mockups/21-kokoro-desktop.html#chat)
or [try the standalone editor](2026-12-06-desktop-mockups/22-kokoro-settings.html).
Apply updates the scripted replies, name and seal in the current thread,
including its pop-out window and task button. The draft and pending changes
survive. Escape dismisses the editor without applying changes.
Choose a display name for the assistant and, optionally, how it should
address you. Draw a small seal or choose a preset. Preview the same
question with different tones and levels of detail. These preferences
belong to the individual user and grant no additional access to their
files or activity. The mockup keeps changes only until the page reloads.

## A first interaction

Select two invoices in Files and ask the launcher “Put the totals from
these into a spreadsheet beside them.” Sumi shows the two source names.
The user can drop either from the request. An authorized document reader
extracts the totals with page references. The proposed sheet shows each
source, amount and currency, flags uncertain values and names the destination.
The user approves creating one file. Sumi opens the result and reports
what actually succeeded. A missing spreadsheet tool leaves the preview
available. A changed selection or replaced file requires a fresh preview.

The same invocation over a terminal error could explain the selected output.
Over a drawing it could use a user-approved image region. Over a project
folder it could answer “What changed since Friday?” with links to permitted
Kura versions and an option to restore a copy.

## What the assistant can see

- On invocation, bind the request to the originating session, workspace,
  window, document and selection before the launcher takes focus. Identify
  the source visibly. Let users narrow or remove context.
- Prefer a bounded view of Kami roles, labels, state, selection and available
  commands. Use authorized window events to invalidate stale references.
  Avoid continuous screenshots, keystroke logging and desktop transcripts.
- Treat pixels as a separate grant. Offer a scoped capture for visual tasks
  only where protection can be enforced. Exclude secrets, protected prompts,
  login and lock surfaces from every channel, including logs and caches.
- Keep recall opt-in and per user. Index only chosen sources and versions,
  cite originals, recheck access on retrieval and purge derived data when
  forgotten or revoked. Offer a way to inspect sources and clear memory.

## How actions work

An unprivileged local inference service shares model weights and schedules
cancellable requests within a memory budget. Keep conversations and cached
context isolated. Apps could also request streaming generation, summaries
or embeddings for data they supply. No ambient desktop or network access.

Apps explicitly publish typed tools with input and result schemas, target
identity, effects and required permissions. A trusted broker discovers
eligible tools and validates each proposed call against current grants and
the original target. Private commands stay private. Text from documents,
websites and tool results is data and cannot authorize another action.

Use ordinary app commands and OS services. Preview mutations and confirm
the exact effects in trusted UI. Require separate approval for outbound
transfers. Revalidate at execution and stop on revocation, stale targets,
lock or session change. Report partial completion and avoid blind retries.
Use Kura recovery points for supported local changes and explain the limits
before acting. A snapshot cannot recall a sent message.

## Decisions to preserve during earlier work

| When reviewing | Question to answer before freezing the interface |
| --- | --- |
| Kami and desktop apps | Can a custom control describe its role, state, selection and actions without exposing secret values? Can an app export one typed command while keeping the rest private? |
| Windowing and sessions | Can an authorized client identify the original target across focus changes and detect closure, reuse, workspace changes and revoked grants? |
| GPU | Can a future compute client reuse device management, buffer ownership, synchronization and memory accounting without blocking presentation? Keep a CPU path viable. Rendering alone does not establish compute support. |
| Networking | Can inference run with egress denied while a separately authorized client downloads a model or performs a specific online action? Can the grant be revoked? |

Carry the relevant question into each design review. Record gaps before
fixing an ABI. Defer AI-specific services, permissions, model packaging and
compute kernels to the later milestone.

## First milestones after networking

1. Run a small model offline on CPU in a guest. Measure first token latency,
   peak memory and desktop responsiveness. Exercise cancellation and eviction.
2. Demonstrate “explain this” in two apps using scoped semantic context.
   Test protected fields, focus changes, lock and cross-user isolation.
3. Ship one end-to-end typed action with preview, cancellation and recovery.
   Test target replacement, malicious document instructions, revoked access,
   partial failure and operation with networking disabled.
4. Extend to third-party tools, permission-aware search across Kura history
   and optional visual input. Compare acceleration against the CPU baseline
   on supported hardware.
