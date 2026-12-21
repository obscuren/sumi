# KuraFS Stages 7B through 7E · A recovery permission for one request

[Recovery authority](2026-12-21-sumi-kura-stage7-authority.md) ·
[Owner decisions](2026-12-21-sumi-kura-stage7-design.md#owner-decisions) ·
[Qualification](../plans/2026-12-21-sumi-kura-stage7-qualification.md)

The [authority slot](../../../user-std/kurafsd/src/rescue/authority.rs)
answers one question on an admitted read-only mount. A public health
request or integrity check has no way to acquire or spend a permission.
For example, after listing the earlier states, the administrator must
authenticate again to preview one. The menu discards the previous result
on leaving the screen. The ordinary tree stays public throughout.

## What the verifier can establish

The [verifier](../../../user-std/accountd/src/check.rs) returns the uid
for a single administrator or owner operation. Under the boot
maintenance policy an administrator can read one detailed report, list the retained roots or preview
one named root. That verdict cannot change the pool, create a login,
open account storage or read someone's private files. Each private
selection and export needs an independent owner verdict and binding to one home.
An administrator recovering their own files must meet that same rule.

## Lifetime and ownership

1. A new `Served` mount owns one disconnected `Authority`. Replace it only
   when establishing the private verifier connection at startup. Bind its
   lifetime to this boot, process, verifier and mount. Keep one slot for
   the single recovery console.
   Another connection cannot evict a request or extend its deadline.
2. Before asking for proof, build a `Request` from trusted state. Give it a
   strictly increasing local operation number, a console session, the
   live tree directory connection and the kernel's full sender stamp. Require the
   unprivileged rescue identity. Bind read admission, mount, device UUID,
   media generation, pool UUID, installation UUID, installation generation,
   and the committed root's full
   [`RootId`](../../../crates/sumi-kurafs/src/pool/rewind.rs).
   Refuse missing evidence. A driver generation of zero is valid.
3. Keep the `Challenge` in the private reply handler. It identifies a
   unique live allocation inside the service. Never serialize it or accept
   one over a client connection. A stale verifier response cannot match the
   next allocation while its old handler still owns the original reference.
   Cancel the pending private call and release the reference on every exit.
4. Call `verified` once from that handler. Match the request and its
   permitted principal. A missing or malformed verdict for the active
   challenge spends the slot. An obsolete handler cannot approve or
   discard a newer request. The deadline stays at **120 seconds** from
   `begin`, using monotonic nanoseconds as in K-I2. Expire exactly at
   that deadline. Reject overflow and invalidate on clock regression.
5. Under the service lock, independently recheck the caller, live authority,
   media and operation. Pass the current request and principal to
   `consume`. It clears the slot before dispatching the stored action.
   A mismatch, missing principal or operation error requires a fresh
   challenge. The client gets the permitted result only.

For commit 41, the request also records the target slot digest. A different
digest invalidates the request even if the operation, source and commit
number still match. The engine must check that the target remains retained
and eligible. D26 separately requires proof that current identities and
credentials survive before any future rewind.

## What the read handler checks

`Served::verified_read` spends the slot even when a later check fails.
It requires the original tree directory, confined read-only, with the
same kernel sender, opening process, application and credentials. It
checks the current storage report and the mount's pool and commit.
`Source::matches_pool` also checks the provisioning boundary, installation
identity and generation. [`Pool::committed_root`](../../../crates/sumi-kurafs/src/pool/rewind.rs)
returns the device UUID and selected slot's identity for a read-only
single-device mount. A failed pool or a missing canonical slot supplies
no identity. This is the held view. Each operation also needs a fresh
read through the independent handle to that same partition.

| Approved operation | Evidence and output |
|---|---|
| Detailed status | Reopen the current head read-only. Compare the root, pool, device and installation record. Build a `PoolStatus` request from the bound revision and read the held view's report, including in-memory findings. |
| Retained-root list | Require the survey’s head, pool, size, device and installation record to match the held read-only mount. Reread the record before returning the checked list. |
| Preview | Require an eligible target with the same commit and slot digest. Check the preview's pool, head, target and installation record. Format only this preview. Keep its confirmation token private. |

The [engine](../../../crates/sumi-kurafs/src/pool/rewind.rs) reads the
newest root and then surveys the retained slots. It checks that both
reads name the same device, pool, size, installation record and full
head identity. Each target open must see the complete surveyed ring,
including the newest slot. An earlier slot that becomes newest could
otherwise pass a different set of eligibility checks. The selected
slot itself must still match before its contents can contribute a
reason or a preview. A damaged
tree can still appear as unreadable if the survey remains consistent.
A disappearing slot or a changed identity invalidates the entire list.
The engine rechecks the ring before returning the list and the reopened
head before counting changes for a preview. Even a matching final head
cannot justify contents read from a different target in between.

For a mounted list, `Pool::rewind_targets_for_mount` compares the
installation record inside the survey against the held record. The
provisioning boundary and default system can change without altering
any slot. Reads before and after the survey alone cannot establish
which record the engine used.

The [formatters](../../../user-std/kurafsd/src/rewind_view.rs) never
reopen the disk. Public requests cannot spend an approval, even on the
same connection. The serving loop takes the earliest deadline for
authority, check and export. Closing a connection removes its pending
work. Rescan replaces the entire storage instance.

## Private exchange

The [wire definitions](../../../crates/sumi-proto/src/rescue/password.rs)
use five ordinals. All requests reject extra bytes or handles. Transaction
numbers match replies and have no authority.

| Message | Route | Meaning |
|---|---|---|
| `BeginRead` (0x1922) | Tree, no handles | The embedded request has transaction zero. Accept only canonical detailed status, root list, preview, private `Select` or `Run`, or an `ACTION` review or application. Bind the console process and its stamped read-only directory connection. OK allows a prompt. |
| Original request | Same tree, nonzero transaction | Require the same question and one handle for a queued `accounts::Verify` event from this process. No password is in the tree payload. |
| `VerifyRead` (0x1923) | Private mount channel from init | The verifier receives the pid, app, deadline, four lengths and three handles. These carry the read-only account bytes, password receiver and single-use reply channel. |
| `Verdict` (0x1924) | New private reply channel | Accept a uid only from this worker, with no handles and no transaction. A closed channel without a verdict means refusal. |
| `VerifyOwner` (0x1925) | Private mount channel from init | The same three handles and deadline as `VerifyRead`, plus a bounded login. Check that the supplied credentials name that user and that the home path matches. |
| `OwnerVerdict` (0x1926) | New private reply channel | A uid for that owner request only. Reject an administrator verdict here. Require a unique live home with the same uid and bound UUID. |

The [guest handler](../../../user-std/kurafsd/src/rescue/password/guest.rs)
does no terminal input. Once the password is queued, allow up to ten
seconds for the worker within the original deadline. Close all temporary
handles on failure. Never retry a failed proof automatically. After a
verdict, take a new clock reading and reconstruct the binding before
dispatch. Validate media again at the point of use. Unlike the export
device, the fixed source driver reports a constant generation (D17).
Check the device, pool, installation record and full root identity.
A rescan replaces the mount and channels. These checks cannot distinguish
a byte-identical physical replacement or detect a whole-image rollback.

Only [`Pool::recovery_head`](../../../crates/sumi-kurafs/src/pool/rewind.rs)
can supply current authority. A read failure, invalid nonzero slot or
misplaced recent commit could hide a newer account change. Refuse even
when both opens agree on the newest readable root. Do not change public
admission. Require the same evidence throughout a list or preview.

## Private work in 7C

The [selection handler](../../../user-std/kurafsd/src/rescue/password/owner.rs)
binds the canonical `Select` body to the admission serial, digest, access
and live generation. The owner can select only their home or a relative
path inside it. The [copy handler](../../../user-std/kurafsd/src/rescue/copying.rs)
keeps the selection and exact plan in memory for one connection. It
derives a fresh review token, distinct from the stable version 2 job ID.
The token alone cannot start a private job.

Verify the owner again on `Run`. Include the acknowledgement bit in the
question. Check D05 and D08 before moving the plan to a worker. Reject a
changed caller, expired review or different source. Read the source
through a second read-only view and verify ownership, traversal and
the ordered list again. Never assign a private home handle to the menu.
The [export messages](../../../crates/sumi-proto/src/kura/rescue/export.rs)
carry no password or reusable authority.

## Source actions in 7D

`ACTION` binds the whole encoded question to the password check.
Review and Apply use separate proofs on one tree connection. After a
review, store the complete plan, principal, device and a random 16-byte
ticket in storage. The ticket identifies the review for at most 120
seconds. It confers no rights. An export abandons it. Recompute the
caller and source after verification. Require the exact phrase for
rewind. A denial is a bare status and carries no account information.

The [handler](../../../user-std/kurafsd/src/conn.rs) defers the final
reply so the [serving loop](../../../user-std/kurafsd/src/serve.rs)
can retire every reader of the target disk. The earlier deadline of the proposal and
the final proof bounds the first write. Verify the terminal peer is
still live. There is no transferable permission or automatic retry.
The old mount stays retired even if the answer is lost. For the wire
layout see [source actions](../../reference/kurafs/independent-recovery.md#source-actions).

## Preserving reinstall in 7E

The same two proofs cover the [reinstall action](../../../user-std/kurafsd/src/rescue/actions.rs).
The review also binds the separate installation disk. After the second
proof the [reader](../../../user-std/kurafsd/src/rescue/install.rs)
opens that disk again and verifies the build and every file. Only its
read-only connection stays open during the exclusive target write.
Even a successful reinstall leaves Keep to a separate decision.

## Reproduce the host checks

From the repository root, run the
[synthetic cases](../../../user-std/kurafsd/src/rescue/authority/tests.rs)
alongside the [mounted service cases](../../../user-std/kurafsd/src/rescue/tests.rs).
They construct disposable in-memory disks. No disk image is needed.

```sh
cargo test --locked --offline --manifest-path user-std/Cargo.toml -p kurafsd --bin kurafsd -- rescue:: export:: rewind_view::
cargo test --locked --offline -p sumi-kurafs --lib pool::rewind::
```

The [engine regressions](../../../crates/sumi-kurafs/src/pool/rewind/tests.rs)
substitute another disposable image for one open, then restore the
original image. The alternate image can have different trees under the
same commit numbers, a different installation record with unchanged
slots, a missing target or a shorter history with the same target. Each
substitution must fail the inspection.
The test device fails immediately on a write or flush.

Check that only an exact, unexpired request with the right principal runs
once. A delayed response, changed root digest, replacement home, stale
generation, revoked owner or lost session must yield no dispatch. The
mounted cases compare two disks whose second commits have different
digests despite matching device, pool and installation identities. Check
that a mismatched held or current root returns no private data and that
the source guard counts zero writes and flushes. Another case changes
only the provisioning boundary for exactly one complete list survey.
It proves that the two lists would differ in eligibility and requires
denial and verifier revocation even when the next read sees the
original record.

Run the verifier and client tests separately. Exercise both live guests
as required by S02. Include the [private worker tests](../../../user-std/kurafsd/src/rescue/tests/owner_tests.rs) in 7C.

```sh
cargo test --locked --offline --manifest-path user-std/Cargo.toml -p accountd --bin accountd --bin account-check
cargo test --locked --offline --manifest-path user-std/Cargo.toml -p rescue --lib
cargo test --locked --offline -p sumi-proto --lib rescue::
cargo test --locked --offline -p sumi-kurafs-serve --lib management::maintenance::
```
