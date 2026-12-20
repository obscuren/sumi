# Phase 11 networking: follow-ups

Open items from milestone 1 (the `virtio-net` driver) and its reviews. Each names where it
belongs. Spec: `docs/superpowers/specs/2026-12-19-sumi-phase11-networking-design.md`; plan:
`docs/superpowers/plans/2026-12-19-sumi-phase11-networking.md`.

## Planned work, outside milestone 1

- **`virtio-blk` and `virtio-gpu` onto `VirtioCommon`'s feature helpers.** Milestone 1 added
  `offered_features` and `accept_features` to `sumi-rt`'s driver module and used them only in
  `virtio-net`, so this branch touches neither of the drivers the graphics work is changing.
  Move both once that work has merged.
- **ARM.** The machine gets no network card yet (`-nic none`), and `drivers-arm.conf` has no
  network section. A card needs the ITS allowlist edit in the kernel for a network slot, the
  section, and the boot steps that `guest_steps` now drops on ARM (`NET_BOUND`, `NET_UP`,
  `netraw`'s rounds).
- **Checksum offload** (`VIRTIO_NET_F_CSUM`, `GUEST_CSUM`) and other offloads: none are
  negotiated, so the header `netd` writes stays all zeros. Revisit if throughput matters.
- **NET1 for every `/dev/net*`.** The rule names `/dev/net0`. Generalise it before a second
  card exists.
- **Listen grants reach `Bind`.** Milestone 2's plan must say how a grant from
  `services.conf` or `privd` reaches a socket's `Bind` (spec §5.3, NET5). Settled in milestone
  2 Task 8: first as "the socket is made by `Socket` on the grant's connection; `Bind` carries
  no handle"; after the owner's 2026-12-20 ruling (`handle_info`, H9) the grant's end travels
  in `Bind`, `netd` recognises it by its peer id and hands it back in the reply (NET4).
- **`privd`'s wording** still calls a net grant "a connection `netd` serves" (its `main.rs`
  docs and `grant_net`): true of the channel, but a listen grant is now shown in `Bind`, not
  spoken on. A doc touch-up for the next `privd` change.
- **A handed-back grant whose reply waits.** While a socket's outbox is full the shown grant
  waits with its reply, so the holder is without it until it drains its control channel; a
  socket that closes first has it closed. Acceptable (only the holder's own socket holds it
  back); noted for the guest check.
- **`devd`'s `stop_wait` on ARM** stays 7 (`arm-boot-services.conf`) until ARM has the card.
- **How a person lists every app's sockets** (`net sockets -a`): only `/admin/net` may list
  them, and no grant does. Whether `privd` mediates it (an action like `processes.list` for
  `ps -a`) or something else is open for milestone 3, or an owner ruling (spec §5.4, NET5).

## Milestone 2 Task 8: noted, not changed

- A failed `/etc/net.conf` save still replies `OK` to the `Configure` and is only logged (the
  change holds until `netd` restarts), and it can leave `net.conf.new` behind.
- The save runs synchronously in `netd`'s loop (write, sync, rename); acceptable because only
  an administrator configures, rarely.
- A malformed or commented `/etc/net.conf` is overwritten on the first `Configure` (`netd`
  writes the settings it runs with, which for a refused file are the defaults; comments go).
- Remembered `privd` approvals are keyed by action, so `remember=5m` on `net.listen` covers
  any port for those 5 minutes, not just the one approved. Owner call.

## For the first guest run (after the rebase onto main, 20 December 2026)

- Every x86 normal-style boot now requires `NET_BOUND` and `NET_UP`; the rescue and
  export-disk boots start `virtio-net` beside `blk1` without checking for it.
- `virtio-net`'s `reserve_kernel_bytes` went from 512K to 256K so that `devd`'s 4 MiB still
  covers x86 with the GPU (a reserve guarantees memory and caps nothing). Measure the
  driver's kernel memory in the first guest run and raise it, with `devd`'s, if it needs more.
- `kura::tests::sync_retries_when_full` (xtask) fails with `NoSpace` on this Mac, on main as
  on this branch; not a networking test.
- Optional: match the card as `pci:1af4:1041@00:07.0`, as main now does for the disks.

## From the first guest run (milestone 2 Task 10)

- **For the owner:** the guest step "driver restart mid-transfer" is left out of `netcheck`.
  A restart needs `/admin/devices`, which D6 keeps from every test program in the login
  configuration. Options: a one-time restart grant from `privd` for `virtio-net` (D6 allows
  a restart through one, A6; needs a policy line or the admin box in the login test
  config), or the step in a configuration without that rule. Until then `netd` keeping TCP
  across a driver restart is host-tested only (NET7).
- The network stack took the login boot to 108 174 frames on x86 and 108 485 on aarch64:
  `ROOT_FRAMES` and `ROOT_FRAMES_FLOOR` went to 108 000, and the Doom boot's floor estimate
  to 106 400, still unmeasured (the owner's `cargo xtask doom-boot` would measure it).
  After the rebase onto main (phase 9.11 K1) the login boot read 107 830 on x86 and 108 146 on
  aarch64, main's own additions to the image: both went to 107 000, the Doom estimate to 106 000.
- `netcheck` runs in every boot of the login image; only the login boot has the forwards,
  so the others log `netcheck: FAIL … ` and `netcheck crashed (exited with 1)` by design.

## Minor review findings

Settled in milestone 1's fix wave:
- Spec §5.3: the `NoMemory` backoff timer stops once the event is queued; any write failure
  but `ShouldWait` and `NoMemory` ends the socket.
- Spec §5.5: `dnsd`'s outstanding queries stay below its per-app socket cap; the paragraph's
  lines reflowed.
- Plan: Task 1 says a `u8` count; milestone 2's host tests name the UDP peer set's eviction.
- `netdev_lists_are_bounded` checks 0 and 65 entries on all four list messages, both ways.
- `Nic::complete` no longer pretends to count a head the split queue never hands back.
- `serve::request` sheds a message with `txid` 0 (an event's shape), releasing its handles.
- Docs: `Received` may carry frames up to the slot less the header; `Nic::closed` returns true
  for other connections and wants the outbox cleared first; `Nic::delivered`'s wording;
  `Outbox::flush`'s bound under other errors.

- The driver (`virtio-net`): the link is read again after a client's reset, so the next
  `GetInfo` is current; `queue_pages` unmaps and unpins on a failed pin; the docs say how
  `STOP` is bounded (`devd`'s kill after 1 s) and that a stalled client costs a wake-up every
  10 ms; `serve::request`'s `None` sheds a message and keeps the connection (doc fixed).
- `netraw`'s doc says the driver answers a pool only `OK` or `INVALID`; its `BUSY` retry is
  kept as a guard.

Left as they are:
- `attach_pool` does not call `Pool::new`: `Pool::new` takes the object and drops it on a
  refusal, while `attach_pool` must hand a refused object back to be unpinned and closed.
- `client_close_resets_before_unpin` records the release after `closed` returns: the release
  list is borrowed by `closed` itself, so the reset closure cannot look at it.
  `failed_reset_keeps_the_pool` pins the order instead (a failed reset releases nothing).
- `SplitQueue::take_used` takes at most a queue's worth of entries per call, by design (NET2);
  a good entry behind junk waits for the next interrupt.
- The driver reads the link (about ten register reads) on every interrupt, because the
  configuration change shares the MSI-X vector and there is no ISR to read. Reading it only
  when `config_generation` moves would be cheaper under TCG; worth doing if `netd`'s
  throughput checks show it.
- On x86 a driver slower than 10 s to bind makes `netraw` say "no network card" instead of
  `FAILED:`; the boot still fails, on the missing ARP lines.
