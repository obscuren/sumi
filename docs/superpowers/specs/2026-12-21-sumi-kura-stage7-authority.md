# KuraFS Stage 7 · Recovery authority

21 December 2026 · [Decisions D01–D03, D05–D08, D15, D19 and D25–D31](2026-12-21-sumi-kura-stage7-design.md#owner-decisions)
· [Plan](../plans/2026-12-21-sumi-kura-stage7-plan.md)

When the installed system cannot start, the owner can still inspect its
health, run a read-only check and browse public files. A detailed report
requires the password of a current administrator. If the account record
cannot be read or verified, keep restricted operations locked. Recovery
cannot create a replacement administrator.

D29 keeps revision 6 on both new and existing pools. No extra credential,
enrollment, recovery directory or upgrade is required. Revisit recovery
codes when designing disk encryption. These checks protect Sumi's own
interfaces. They cannot protect an unencrypted disk against physical
access, modified boot software or replacement with an earlier image.

## What proof can authorize

The storage service evaluates current media safety **and** the requested
scope on every operation. A proof cannot clear a stop. A disk identifier
or typed confirmation alone never conveys permission.

| Request | Required proof | Further limits |
|---|---|---|
| Cause, access, public health, public browsing, damage check | Physical rescue console | Only progress and a verdict for checks. No administrative counts, hidden names, service storage or raw devices. |
| Look for disks again, restart or shut down | Local menu confirmation with Cancel selected by default | A private one-use event to init. Retire the entire recovery session. Never grant a normal power handle or select a trial. |
| Public export | Physical console | Check public access through every ancestor. Confirm the destination and the plan separately. |
| Detailed diagnosis, rewind list or preview | Fresh administrator password under the boot maintenance policy | Return only information needed for that operation. No private file contents. Inspection never writes. |
| Private selection and export | Current owner’s password (7C) | One bound home and selected paths. Enforce file ownership and read and traversal permission. Require fresh export consent, including a distinct acknowledgement on the same plan screen for private FAT32. |
| Trial control, rewind, preserving reinstall | Current administrator’s password for the exact operation | Apply all admission, confirmation and exclusive-writer checks. No file read grant. No password reset or creation of another administrator. |
| Installation on a proven blank disk | Local console, trusted media and typed target | No existing identity to authenticate. Reject uncertain blankness. |

An administrator recovering their own files still obtains a personal
grant. Never combine one user's authorization with another user's
selection. A private entry, its completion record and its damage report
need the same privacy treatment. A prior export record cannot authorize
inspection of another user's files. Treat destination metadata as
untrusted input. Never use a private path in a public error message.

### Public and personal paths

At the baseline, a successful lookup as the rescue identity (90) could
count as public ancestry. The [7B public walk](../../../user-std/kurafsd/src/rescue/public.rs)
checks each component before opening the next one. Only checked connections
can become the base for a relative open. The
[selection code](../../../crates/sumi-kurafs-serve/src/export/source.rs)
requires both the opener's ordinary rights and search by others on every
ancestor, read and search by others on listed directories and read by
others on regular files. A known child below a searchable `0711` directory
can qualify even when the directory cannot be listed. Symlinks, service
volumes and jumps into `.versions` have no public proof. Public summaries
omit private names and untrusted prior-record paths. A later worker must
recheck the same conditions at its pinned root before copying. A rescan
must retire every connection whose proof belonged to the old mount.

Personal access is a bounded service operation. Resolve the home using
the verified account’s current mapping and stable volume identity. Resolve each path inside that home at the
authorized root. Never mount a user's home as a general rescue namespace
or impersonate its owner in a shell. Unreadable accounts block private access. Missing ownership, a
reused name or number, an unverified group or a different home cannot
expand access. Restrict the initial private operation to selected live
files. Export before rewind reads the current state being put at risk.

## Where verification runs

The [rescue configuration](../../../user/conf/rescue.conf) includes
`account-check`, a [verification-only build of accountd](../../../user-std/accountd/src/check.rs).
It runs from the boot module, publishes no nodes and has no installed
namespace, identity authority, account writer or raw device. The regular
login service stays offline. Each verdict applies to one exact request.
A review cannot authorize a later change.

1. After admission, [init](../../../user/init/src/verifier.rs) starts
   the verifier once and sends it the storage peer through a private
   channel. On rescan, retire the old session and storage service. Send
   the new peer to the same worker. Keep the existing per-name rate
   limiter. Loss of the verifier leaves the public path available.
2. The [menu and shell](../../../user-std/rescue/src/proof.rs) request
   a prompt on a dedicated tree connection. Require the foreground
   terminal. Hide both fields. Clear transient input and request buffers
   after use. Never put passwords in arguments, logs or tree payloads.
   Cancellation, expiry or disconnection ends the request.
3. The [storage service](../../../user-std/kurafsd/src/rescue/password/guest.rs)
   rechecks the head. It sends a read-only memory handle, the queued
   password receiver and a separate reply channel to the verifier.
   Only storage holds the reply peer. The verifier checks the kernel
   stamp on the password against the requester. It refuses extra handles,
   additional messages and closed channels.
4. The [worker](../../../user-std/accountd/src/recovery.rs) verifies
   the password using the existing account parser, Argon2id workspace,
   unknown-user path and [per-name limiter](../../../crates/sumi-accounts/src/limit.rs).
   Resolve the trusted [maintenance policy](../../../user/conf/policy.conf)
   against this record. Neither a remembered grant nor a password exemption
   applies. Return the approved uid privately or close the reply channel.
   The console receives a result or a generic failure.

### Account evidence

The [input view](../../../user-std/kurafsd/src/rescue/inputs.rs) reads
only the unique service volume `service/accountd` from the provisioned
read-only mount. Require a root directory owned by 0/0 with mode 0700,
four distinct single-link regular files owned by 0/0 with mode 0600
and no `new.ready` entry. Use engine lookups without following links.
A pending save blocks verification. Never finish a save, consult spare
files, try older snapshots or substitute the public account copies.

Bound `passwd`, `group`, `hashes` and `retired` together to 16 MiB
before reading. Before allocating member strings, count the entries
in all group lists. Bound the total to 65,536 (4,096 users times
16 groups). A byte limit alone cannot bound the cost of many short
names. Use the same [limit](../../../crates/sumi-accounts/src/files.rs)
for the verifier and the stored-data check.
Reject a root selected from an incomplete slot scan,
even if reopening yields the same root. Transfer only those bytes in order. Storage retains the
only writable memory handle for clearing the populated region on return.
Verifier buffers are cleared after use. No boot image contains a seed.

### Authority lifetime

See [one-operation grants](2026-12-21-sumi-kura-stage7-grants.md)
for exact transaction, source and cancellation checks. There is no
authenticated console mode. Inspect, list and preview each require
fresh input. Public checks and their polls never obtain a grant.
In 7C, verify the current owner twice. Bind the first password to the
exact selection and admitted destination. Bind the next to the retained
plan, including the private FAT32 acknowledgement. Neither permits
a different request. The [wire exchange](2026-12-21-sumi-kura-stage7-grants.md#private-exchange)
separates owner and administrator replies.

### What a rewind can change

An earlier root may contain an old password or a deleted administrator.
Show this risk in the authorized preview and offer export first.
D26 blocks rewind unless storage can prove that current identities,
credentials, memberships and home bindings will survive. D31 requires
identical settled account files and unchanged home ownership. Recheck
under exclusive admission before mutation and discard old sessions. An
administrator's password and the typed target confirmation cannot waive
this check.

### Authorizing a source change

On an admitted pool the menu can propose Keep, Discard, rewind and
[preserving reinstall](2026-12-21-sumi-kura-stage7-grants.md#preserving-reinstall-in-7e).
Use a separate administrator check for the review and for
Apply. Restrict both to the same principal on the same connection.
Only the [storage service](../../../user-std/kurafsd/src/rescue/actions.rs)
can acquire the exclusive writer after retirement. Neither the shell
nor the menu receives a disk handle. See [S02 and S03](../plans/2026-12-21-sumi-kura-stage7-qualification.md#additional-acceptance-cases).
