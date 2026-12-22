---
title: "virtio-net: frames across a trust boundary"
description: How the network driver moves frames between an untrusted card and netd, safely.
audience: internals
subsystem: networking
topic: virtio-net
status: current
verified_at: "d2fd17e0fce2172ed6c2327affe129de37e9d1dc"
order: 10
sources:
  - user/virtio-net/src/main.rs
  - crates/sumi-netdev/src/
  - crates/sumi-proto/src/netdev.rs
  - crates/sumi-virtio/src/queue.rs
  - user/conf/drivers.conf
  - user/conf/drivers-arm.conf
  - kernel/src/arch/aarch64/its/layout.rs
  - user/devd/src/main.rs
  - user-std/netd/src/device.rs
  - user-std/netd/src/iface.rs
  - user/testprogs/src/bin/netraw.rs
  - user/testprogs/src/bin/netcheck.rs
---

# `virtio-net`: frames across a trust boundary

A network card writes received frames straight into memory by DMA, at
addresses the driver gave it. Suppose the driver hands the card a buffer,
then crashes. The card still holds that address. If the memory is freed and
reused for something else, the next frame the card receives lands in it. If
the card itself is buggy or hostile, it may report a frame longer than the
buffer, or a buffer the driver never gave it.

This chapter explains how Sumi's driver for the virtio network card,
`virtio-net`, keeps three parties apart: the device, which is untrusted; the
driver, which may crash; and `netd`, the network service, whose memory the
frames live in.

**Prerequisites.** You should know what DMA is, the outline of a virtio
device (feature bits, virtqueues, a status register) and Sumi's handles,
channels and memory objects. The [networking overview](../../subsystems/networking/README.md)
introduces `netd` and the other parts.

**After reading this chapter you should be able to:**

- explain why the slots of a frame pool need one owner at a time, and what
  goes wrong without that rule;
- trace a frame from `netd` through the driver to the device and back,
  naming the code that takes each step;
- say what a driver restart does to memory, frames and TCP connections, and
  which invariants and tests support that.

## The problem: three parties and one memory

A *virtqueue* is how a virtio driver and its device share work. It has three
parts in memory both can reach.

- The **descriptor table** lists buffers: a physical address, a length, and
  whether the device may write it.
- The **available ring** is where the driver publishes the head descriptor of
  each buffer chain it hands over.
- The **used ring** is where the device returns a head when it is done, with
  the number of bytes it wrote.

The driver *pins* a buffer's memory before it hands it over, so the kernel
neither moves nor frees it while the device may write there. Without an
IOMMU nothing stops a device from writing anywhere it is told, so the safety
of every buffer rests on two rules: hand the device only memory that is
pinned for it, and take nothing back until the device has stopped.

Three ways this can go wrong matter here.

- **A stale address.** A buffer is freed or reused while the device still
  holds it. Its next DMA corrupts whatever now lives there.
- **A lying device.** The used ring is written by the device. It can name a
  head that was never handed over, report a length larger than the buffer, or
  run its index far ahead.
- **Double ownership.** The driver gives a buffer to its client while the
  device still holds it, or gives it to the device while the client is still
  reading it.

## The model

`virtio-net` and `netd` are two processes (design decision D1 in the
[networking design](../../superpowers/specs/2026-12-19-sumi-phase11-networking-design.md)).
The driver moves raw Ethernet frames and nothing else. `netd` runs the TCP/IP
stack and is the driver's only client.

**Design decision.** The frames live in memory that `netd` makes and lends,
not memory the driver owns. The driver pins it for the device and never maps
it. `netd` reads and writes it through its own handle (`vmo_read`,
`vmo_write`), never through a mapping, so closing that handle leaves it
nothing of a pool.

The parts and what each owns:

- **`devd`** keeps its own handle to the driver's DMA object: the right to
  pin memory for this device. Closing it turns bus mastering off.
- **`virtio-net`** owns two `SplitQueue`s in one pinned 8 KiB object:
  `receiveq1` (index 0) and `transmitq1` (index 1), `min(64, offered)`
  entries each.
- **`virtio-net`** owns `sumi_netdev::Nic`: one `Slot` state per slot of the
  pool, the heads in flight and the counters.
- **`virtio-net`** owns `sumi_netdev::serve::Outbox`: the events not yet sent
  to the client.
- **`netd`** owns `netd::device::NetDevice`: its handle to the pool, an
  `Owner` per slot and the requests not yet answered.

The rules are host-tested in the library crate `crates/sumi-netdev`. The
program, `user/virtio-net/src/main.rs`, maps registers and moves messages.

### How `devd` binds the driver

`devd` reads `/boot/etc/drivers.conf`. The `[driver virtio-net]` section
matches `pci:1af4:1041`, inside the modern virtio range `devd` drives
(`VIRTIO_MODERN`, 0x1040 to 0x107f). Before each start `devd` builds the
device's objects in a fixed order (invariants D2 and D5): the DMA object
first, the configuration space, an MMIO object per memory BAR, one MSI
interrupt, the device reset, and only then memory decoding and bus
mastering. It hands them to the driver in one `DeviceInfo` message on the
bootstrap channel `device`, and binds the driver's node `net` at `/dev/net0`
(`publish = net:/dev/net0`).

The driver gets no namespace. `main` refuses to run with one
(`holds_no_namespace`), so it can reach nothing but its own device and the
connections opened to it. Invariant NET1 keeps `/dev/net0` out of every view
but `netd`'s.

### Bring-up

`Device::find`, `Device::negotiate` and `Device::start` follow virtio 1.x
§3.1.1. The driver resets the device and sets ACKNOWLEDGE and DRIVER. It then
accepts features with `sumi_netdev::negotiate`: `VERSION_1` (required), `MAC`
(bit 5) and `STATUS` (bit 16) when offered, and nothing else. No checksum
offload, no mergeable receive buffers, no control queue. It sets FEATURES_OK
and reads it back. It lays out both queues, points both at MSI-X entry 0
(and the configuration change too when `STATUS` was accepted), enables them
and sets DRIVER_OK.

**The order of writes.** The device reads the queues from memory and learns of
new entries from a register write. On aarch64 nothing orders the two by itself.
The driver therefore puts a release fence before it enables the queues, so that
the device sees empty rings, and one before every notify (`Device::notify`), so
that the device sees the new index. Without the second, the device can find the
queue empty and wait for a notify that never comes. On x86 the fence holds back
only the compiler. The fence is right for QEMU's device. It has not been
checked against real ARM hardware.

`sumi_netdev::config` reads the MAC address and link from the device
configuration, rereading while `config_generation` changes. Without `MAC` it
makes a locally administered address from `random_get`. The driver logs
`net0: mac <mac>, link <up|down>`.

Every region the device's capabilities name (common configuration, ISR,
notify, device configuration, the MSI-X table) is checked against its BAR's
size before it is touched (`Bars::region`). A device that refuses any step is
marked FAILED and the driver exits 2.

### The frame protocol

The protocol on `/dev/net0` is in `crates/sumi-proto/src/netdev.rs`. A
*slot* is a fixed-size piece of the pool. Each slot starts with 12 bytes of
room for the device's `virtio_net_hdr`, then the Ethernet frame. A `Frame`'s
`len` counts the frame alone.

| Message | Ordinal | Direction | Meaning |
| --- | --- | --- | --- |
| `GetInfo` / `Info` | 0x1600 | request | MAC, MTU 1500, link, frame counters |
| `AttachPool { slot_size, slots }` | 0x1601 | request, one handle | lend the pool's memory object |
| `PostRx { slots }` | 0x1602 | request | empty slots to receive into |
| `Transmit { frames }` | 0x1603 | request | filled slots to send |
| `Received { frames }` | 0x1610 | event | frames that arrived; their slots are the client's again |
| `Sent { slots }` | 0x1611 | event | slots the device has sent |
| `Link { up }` | 0x1612 | event | the link changed |

A list carries 1 to 64 entries (`MAX_BATCH`). Requests have a nonzero `txid`
and get a bare status reply; events have `txid` 0. A message with `txid` 0
from the client is shed with no reply (`serve::request`).

A pool is accepted only if a slot holds the header and the longest frame,
divides a page, and the pages cover every slot (`shape_ok`, `covers`). So a
slot never crosses a page, and each is one physically contiguous buffer
whatever pages the pin returned. `MAX_SLOTS` is 256.

### One owner per slot

`Nic` keeps one `Slot` state for every slot of the pool.

```mermaid
stateDiagram-v2
    [*] --> Client: AttachPool accepted
    Client --> RxWaiting: PostRx
    Client --> TxWaiting: Transmit
    RxWaiting --> InRx: pump, room in receiveq1
    TxWaiting --> InTx: pump, room in transmitq1
    InRx --> Delivering: used entry, length plausible
    InRx --> RxWaiting: used entry, length implausible (dropped, counted)
    InTx --> Delivering: used entry
    Delivering --> Client: its Received or Sent event was sent
```

**Figure 1. The states of one slot in the driver.** A slot the client holds
becomes waiting when it is posted or transmitted, and moves into its queue
when there is room. When the device returns it, a plausible receive or any
transmit becomes delivering. A receive with an implausible length is dropped,
counted and posted again. A delivering slot is the client's again only once
the event naming it has been sent.

A `PostRx` or `Transmit` is checked as a whole before anything changes
(`Nic::check_slots`): every slot must be the client's (`Slot::Client`),
inside the pool, and named once. A `Transmit`'s frames must be 14 to 1514
bytes (`MIN_FRAME`, `MAX_FRAME`). Anything else is `INVALID` and changes
nothing.

The `Delivering` state is the subtle one. A finished slot is not the client's
until its event has left the driver (`Nic::delivered`, called from
`Outbox::flush`). Until then the client cannot hand it back, so a slot can be
in at most one waiting event. A client that stops reading its channel
therefore cannot make the driver's queue of events grow beyond the pool.

`netd` keeps the mirror image. `NetDevice` records an `Owner` per slot and
the `txid` of the request that last handed each slot over (`hand_over`). A
`Received` or `Sent` naming a slot the driver does not hold, or a slot of the
other kind, is ignored and counted. A refused `PostRx` or `Transmit` gives
back only the slots that request still holds (`still_held`), so a late or
out-of-order refusal never makes `netd` write a slot the driver holds. At
most 128 unanswered requests are remembered (`PENDING_MAX`).

## Worked example: one frame out, one frame in

`netd` has just attached its pool. Its constants (`user-std/netd/src/device.rs`)
fix the shape: 64 slots (`SLOTS`) of 2048 bytes (`SLOT_SIZE`), 128 KiB in
all, 32 pages. Slots 0 to 31 receive (`RX_SLOTS`) and slots 32 to 63
transmit. Two slots share each page. Once the pool is accepted `netd` posts
all 32 receive slots and keeps the transmit slots in a free list,
`tx_free = [63, 62, …, 32]`, from which `pop` takes slot 32 first.

QEMU offers queues larger than 64 entries, so both queues have 64 entries
(`QUEUE_SIZE`). The physical addresses, descriptor heads and frame lengths
below are examples; each boot differs.

```mermaid
sequenceDiagram
    participant N as netd
    participant D as virtio-net
    participant V as device
    N->>N: write 12 zero bytes + 42-byte ARP request at pool offset 65 536
    N->>D: Transmit { frames: [slot 32, len 42] }, txid 7
    Note over D: slot 32 is Client: TxWaiting(42)<br/>pump: descriptor (P32, 54 bytes, read-only)
    D->>V: publish transmitq1, notify
    D-->>N: OK (txid 7)
    V-->>D: interrupt; used entry for that head
    Note over D: slot 32 Delivering, tx_frames + 1
    D-->>N: Sent { slots: [32] }
    Note over D: event sent: slot 32 is Client
    V-->>D: interrupt; receiveq1 used entry, 72 bytes
    Note over D: 26 ≤ 72 ≤ 2048: slot 0 Delivering
    D-->>N: Received { frames: [slot 0, len 60] }
    Note over N: read 60 bytes at offset 12,<br/>use the frame, repost slot 0
    N->>D: PostRx { slots: [0] }
```

**Figure 2. An ARP request sent from slot 32 and a 60-byte frame received
into slot 0.** `netd` fills a transmit slot and sends `Transmit`. The driver
queues the slot for the device and answers at once. When the device has sent
it, the driver tells `netd` with `Sent`. A frame then arrives in a posted
receive slot, the driver checks its length and tells `netd` with `Received`,
and `netd` posts the slot again once it has read the frame.

Step by step:

1. After its DHCP lease, `netd` needs the router's Ethernet address for a
   packet ([Next hops](netd.md#next-hops)). `NetDevice::can_transmit` is true, so
   `NetDevice::put` pops slot 32 and writes 54 bytes at pool offset
   32 × 2048 = 65 536: 12 zero header bytes (no offloads) and the 42-byte ARP
   request.
2. At the end of the turn `NetDevice::flush` sends
   `Transmit { frames: [Frame { slot: 32, len: 42 }] }` with a fresh `txid`,
   say 7, and marks slot 32 `Owner::Driver` under `txid` 7.
3. The driver's `serve::request` decodes it. `Nic::transmit` checks that the
   connection is the client, that 42 is within 14 to 1514, and that slot 32
   is `Slot::Client`. Slot 32 becomes `TxWaiting(42)`. The reply is `OK`.
4. `Nic::pump` computes the slot's address with `Pool::slot_phys`: page
   32 / 2 = 16 of the pin's list, offset (32 mod 2) × 2048 = 0. Call it P32.
   It adds one read-only descriptor of 12 + 42 = 54 bytes to `transmitq1`,
   records the head in `tx_heads` and publishes. The driver notifies the
   device.
5. The device sends the frame and returns the head. On the interrupt the
   driver acknowledges, calls `Nic::complete` (slot 32 becomes `Delivering`,
   `tx_frames` grows) and queues `Sent { slots: [32] }`. Once the channel
   takes the event, `Nic::delivered` makes slot 32 the client's.
6. `netd`'s `NetDevice::sent` checks that slot 32 is a transmit slot it gave
   the driver, takes it back and pushes it onto `tx_free`.
7. A reply arrives in receive slot 0, which the device reached at P0 with a
   writable 2048-byte descriptor. The device reports 72 bytes written: the
   12-byte header and a 60-byte frame. `Nic::complete` accepts it because
   72 is at least 12 + 14 = 26 and at most the slot size, 2048, and queues
   `Received { frames: [Frame { slot: 0, len: 60 }] }`.
8. `NetDevice::received` checks that slot 0 is a receive slot the driver held
   and that 60 is within 14 to 1514. When smoltcp asks for a frame,
   `next_frame` reads 60 bytes at offset 12 and puts slot 0 on the repost list.
   This one is the router's ARP answer, so `netd` keeps it for itself. An IPv4
   packet goes to smoltcp, unless it claims to come from 127/8 or from `net0`'s
   own address (`forged_source`, NET4 and NET10). The next flush sends `PostRx { slots: [0] }`.

**What if the device lies?** Suppose in step 7 it reported 20 bytes. That is
less than 26, so `Nic::complete` counts it in `rx_dropped`, puts slot 0 back
as `RxWaiting` and posts it again without telling `netd`. Had it named a head
it never received, `SplitQueue::take_used` would skip the entry, and the
driver would find no slot for it in `rx_heads` either. Had it reported 2040
bytes (a 2028-byte frame, possible in a 2048-byte slot), the driver would
deliver it and `netd` would drop it as longer than 1514. Nothing reaches
smoltcp that the device could not plausibly have written.

## The device is untrusted

Invariant NET2 collects the rules. They are the same as `virtio-blk`'s (D4).

- Every region the device names lies inside its BAR (`Bars::region`).
- `SplitQueue::take_used` looks at most a queue's worth of used entries per
  call and skips any that names no head in flight, so a device that runs its
  index far ahead cannot keep the driver looping.
- A received length below 26 bytes or above the slot is dropped and counted,
  and its slot posted again.
- The driver reads the link again on every interrupt (`Device::link`),
  because the configuration change shares the queues' vector and no ISR
  register is read with MSI-X. It sends `Link` only when the state differs
  (`Nic::link`).

Two queues and one interrupt vector keep the driver simple. Its loop
(`serve_net`) is: interrupt, acknowledge, take what the device finished,
read the link, add waiting slots, notify, send events, re-arm. While events
wait for room in the client's channel it wakes every 10 ms (`RETRY_NS`) to
try again.

## Failure and recovery

### The client leaves

When `netd`'s connection closes, the driver's `closed` handler forgets the
waiting events, then calls `Nic::closed`. That resets the device first, which
stops its DMA, and only then releases the pool to be unpinned and closed. Both
queues are laid out afresh (`SplitQueue::reset`), so no index, free
descriptor or chain of the old client survives, and the device is brought up
again for the next client. The driver logs `net0: client gone; device reset`.

If the reset does not finish within 100 ms (`RESET_NS`), `Nic::closed`
returns false and releases nothing: the pool stays pinned and the driver exits
5. `devd` then closes the DMA object, and the kernel turns bus mastering off
before it releases the pins (X9). The frames go only after the device can no
longer write them.

A second client is refused `BUSY` (`Nic::open`), so even a view that kept the
node could not share the device with `netd`.

### The driver restarts

`devd` supervises drivers like services. With no restart keys in its
section, `virtio-net` gets the defaults: at most 5 restarts in 60 seconds,
waiting from 100 ms up to 5 s between them. A restart by hand needs
`/admin/devices` or a one-restart grant from it (invariant D6). In the normal
and login configurations only `privd`'s view keeps `/admin/devices`, so a
person restarts a driver through `privd` and its admin box.

```mermaid
sequenceDiagram
    participant A as devctl, with a privd grant
    participant K as devd
    participant O as old virtio-net
    participant N as netd
    participant W as new virtio-net
    A->>K: Restart { name: "virtio-net" }
    K->>O: kill its job
    Note over K: close its DMA object first:<br/>bus mastering off, pins released (X9)
    O--xN: /dev/net0 connection closes
    Note over N: NetDevice::gone: close pool handle,<br/>forget every slot; sockets stay
    K->>W: new DMA object, device reset, start
    loop every 200 ms
        N->>W: open /dev/net0
    end
    N->>W: GetInfo, AttachPool (a fresh pool)
    W-->>N: OK
    Note over N: net0 up again: driver_restarts + 1
```

**Figure 3. A driver restart under `netd`.** A restart request makes `devd`
kill the driver and close its DMA object before anything else. `netd` sees its
connection close, lets go of the old pool at once and keeps its sockets. When
the new driver publishes the node, `netd` opens it, lends a fresh pool and
counts the restart.

Why a fresh pool? The old driver's device may write into the slots it held
until the old DMA object's quarantine ends, which can come after `netd` sees
the close. So `NetDevice::gone` closes `netd`'s handle to the pool at once and
forgets every slot: that memory is never read, written or lent again, and the
kernel frees it when its last pin goes. `NetDevice::open` makes a new memory
object for the next driver. Because `devd` creates the next DMA object only
once the old one is gone (D2), the new driver can pin at once. `netd` would
still treat a pool answered `BUSY` by lending a fresh one after 100 ms
(`ATTACH_RETRY_NS`), as a defence.

What survives is everything above the device. `net0`, its addresses and every
smoltcp socket stay, so TCP retransmits what was lost in between and
connections go on (NET7). Each time a driver brings `net0` up again after the
first, `net0`'s `driver_restarts` in `netd`'s status grows by one
(`Stack::net0_ready`). A client can poll it to tell that a restart happened
and has finished. The [`netd` chapter](netd.md) covers the stack's side.

## Guarantees and evidence

**Invariant.** [NET1](../../invariants.md#18-network-phase-11): only `netd`'s
view keeps `/dev/net0`, and the driver serves one client at a time.

**Invariant.** [NET2](../../invariants.md#18-network-phase-11): the card is
untrusted input to its driver.

**Invariant.** [NET3](../../invariants.md#18-network-phase-11): a frame slot
has one owner at a time, and the device stops before a pool is let go.

**Invariant.** [NET7](../../invariants.md#18-network-phase-11): a driver
restart keeps TCP connections, with a fresh pool.

**Invariants.** [D2 and D6](../../invariants.md#11-services-phase-6): a
driver restart cannot let a device write into stale memory, and restarting a
driver needs the control connection or a grant from it.
[X9](../../invariants.md#9-hardware): DMA stops before its memory is
released.

The host tests of the driver's rules are in `crates/sumi-netdev/src/tests.rs`,
run with `cargo test -p sumi-netdev`. They drive `Nic` against a fake device
that walks the real queues over fake physical memory. `netd`'s side is tested
with `cargo test --manifest-path user-std/Cargo.toml -p netd --lib`.

Each claim, then the tests that check it:

- Only `VERSION_1`, `MAC` and `STATUS` are accepted; the MAC and link are read right:
  `negotiate_requires_version_1_and_keeps_only_three_bits`, `config_reads_mac_and_link`.
- No slot crosses a page; refused pools are released: `pool_slots_never_cross_a_page`,
  `refused_pools_are_released`.
- Slot ownership is enforced, and a slot is the client's only once its event is sent:
  `slot_ownership_is_enforced`, `a_slot_is_the_clients_only_once_its_event_is_sent`.
- Bogus completions are dropped and counted: `bogus_rx_completions_are_dropped_and_counted`.
- Random traffic never panics and releases everything:
  `random_traffic_never_panics_and_releases_everything`.
- Slots beyond a queue wait in order: `rx_beyond_queue_waits_in_order`.
- One client; reset before unpin; a failed reset keeps the pool: `second_client_is_busy`,
  `opens_take_one_client_through_the_node`, `client_close_resets_before_unpin`,
  `failed_reset_keeps_the_pool`.
- Queues start over after a reset: `reset_starts_over_as_new` (`crates/sumi-virtio`).
- Requests map to the rules; events keep their order: `requests_map_to_the_nic`,
  `outbox_keeps_order_until_sent`, `link_changes_are_events_once`.
- `netd` takes a fresh pool and keeps `net0` across a restart, and counts it:
  `driver_restart_takes_a_fresh_pool`, `driver_restart_keeps_net0`,
  `driver_restarts_counts_reattach` (netd).
- `netd` gives back only slots a refused request still holds:
  `late_refusal_gives_back_only_slots_it_still_holds`, `unanswered_requests_are_capped` (netd).

In the guest, milestone 1's `netraw` (the services boot, where no `netd`
runs) speaks the frame protocol directly. It asks QEMU's router for its
address by ARP three times: on a first open, after closing and reopening the
node, and after restarting the driver through `/admin/devices`. Milestone 3's
`netcheck` (the login boot) keeps a TCP transfer running through `netd`
while the logged-in test account runs `devctl restart virtio-net` and types the
password in the admin box (ruling R1). NET7's status records that run of
21 December 2026: `devd virtio-net crashed (killed); restart 1 of 5 in 100 ms`,
then `netcheck: driver restart mid-transfer ok`. Both checks passed on aarch64
too on 22 December 2026, the first day its machine had the card.

**Limits of this evidence.** The region checks against the BARs are checked
by reading only, copied from `virtio-blk`. A failed reset, and a device that
lies, are tested only against the fake device. No test shows that the fences are
needed: leaving one out may still pass under QEMU. The release fence before the
queues are enabled came after those boots. The driver has run with it since, on
both architectures, later the same day.

## Alternatives considered

- **One process.** `devd` could start `netd` itself as the driver. That saves
  a hop per batch, but a driver fault would reset every connection, and each
  new card would mean changing `netd`. Two processes keep TCP state across a
  driver restart and let other drivers plug in behind the same frame
  protocol (design D1).
- **The driver owns the buffers and copies.** The driver could keep its own
  pinned memory and copy each frame into a message. That would make every
  frame cross the channel twice. Lending one pool costs one pin per client
  and no copy in the driver, at the price of the ownership rules above.
- **Offloads and mergeable buffers.** Accepting checksum offload,
  segmentation or `MRG_RXBUF` would raise throughput, but each adds
  device-written fields the driver must distrust. They are refused for now.
  The cost if this is wrong is throughput only.
- **Mapping the pool in the driver.** The driver never needs the bytes, so it
  only pins. `netd` writes the 12 header bytes itself before it transmits
  (quality review of the design), which keeps the driver's address space free
  of client memory.

## Summary

The worked example showed the rule that holds the design together: a slot
moves from `netd` to the driver to the device and back, and at every moment
exactly one of them may touch it. The driver checks what the device reports
before it believes it. When a client leaves, the device stops before the pool
goes. When the driver dies, `devd` stops the device's DMA first, and `netd`
abandons the old pool for a fresh one while its TCP connections wait.

**Implementation.** Start with `Nic` (`post_rx`, `transmit`, `pump`,
`complete`, `delivered`, `closed`) in `crates/sumi-netdev/src/lib.rs`, then
`serve::request` and `Outbox` in `crates/sumi-netdev/src/serve.rs`. The
program's `Device` and `Driver` are in `user/virtio-net/src/main.rs`. `netd`'s
side is `NetDevice` in `user-std/netd/src/device.rs`.

**Further reading.**

- The OASIS virtio 1.x specification: §2.7 (split virtqueues), §3.1.1 (driver
  initialisation) and §5.1 (the network device).
- [`netd`: a TCP/IP stack as a service](netd.md), the client side of
  `/dev/net0`.
- The [networking design](../../superpowers/specs/2026-12-19-sumi-phase11-networking-design.md),
  §5.1.
