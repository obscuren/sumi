# Direct C applications on Sumi

The first C interface supports one ordinary, opaque window per direct
process. It uses the same dispatcher, input source, transport, configuration
serials and frame acknowledgements as Rust. A process started by an
authorised Fude receives one request channel. The C runtime takes it
during bootstrap and consumes it on the first application creation.
There is no bundle identity or permission to manage other windows.

## Building and starting

[Hello in C](../../../user/c/window/hello.c) is the small delegate example.
On the isolated terminal image the issuer copies it into the test home.
Use `tcc -o hello hello.c` and `./hello` in that directory. The dynamic
loader resolves `sumi_window_v1` from libc. The static start object retains
the same entry for `tcc -static`. The two installed headers are
[application.h](../../../user-std/sumi-posix/include/sumi/application.h)
and [window.h](../../../user-std/sumi-posix/include/sumi/window.h).

## Callbacks and polling

Pass a size and major version to `sumi_application_run`. The table must
contain a readable size and describe only readable bytes. The runtime
copies complete fields within that size. Missing callbacks use defaults.
A missing vote allows the action. The context belongs to the caller
throughout the run. Callbacks run on the creating thread and must return
normally. Do not retain an event pointer, re-enter dispatch or release
the application from a callback.

The explicit loop owns the application returned by
`sumi_application_create`. Each call to `sumi_application_next` returns
one of the following results.

| Result | Action |
| --- | --- |
| SUMI_IDLE | A nonblocking poll found no event. |
| SUMI_EVENT | Process the event and call `sumi_application_finish` once. |
| SUMI_DONE | Release the application and return. |
| Negative status | End the loop and release the application. |

Create and show the window during SUMI_DID_FINISH. The application owns
the returned window. A close or a quit can be allowed, cancelled or
deferred. For a deferred vote copy the event ID, then call
`sumi_application_complete` once with that ID and a final vote. Loss of
the desktop invalidates the window and all outstanding decisions.
The normal sequence after the last close includes a separate quit vote.

## Drawing

Resize dimensions are logical. During SUMI_DRAW acquire one frame
with `sumi_window_frame`. Its size is in physical pixels, with exactly
`width` 32-bit XRGB pixels per row. Reconstruct the entire frame.
Commit or release once before finishing the event. On either operation
discard every copy of the pointer, even on failure. Never write into a
submitted frame. The transport waits for a matching release before reuse.
If a draw event finishes without a submitted frame, the runtime supplies
a plain background. Pointer and physical key events carry the wire code
and modifiers. Text services, multi-window bundles and protected roles
are outside this minimal C interface.

## Acceptance

`cargo xtask desktop --headless --terminal` exercises both languages.
[The C checks](../../../user/c/window/check.c) cover a short table with
a partial trailing callback, version errors, polling, duplicate frame
operations, deferred close and disconnection. [The Rust client](../../../user-std/borrowtest/src/bin/windowhello.rs)
uses a delegate or the explicit event loop. The guest compares the
ordered launch, open, close and termination events independently of
focus changes or the number of frames.
