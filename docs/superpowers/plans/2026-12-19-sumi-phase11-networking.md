# Phase 11 networking: implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build Sumi's network from the device up. This plan's first milestone is the `virtio-net` driver: it comes up under QEMU, reads its MAC address, and sends and receives raw frames.

**Architecture:** `devd` starts `virtio-net` like `virtio-blk`, as a supervised user-space actor that holds only its device's objects. The driver's rules are in a pure, host-tested crate (`sumi-netdev`), following the pattern of `sumi-blk`. The frame protocol on `/dev/net0` is in `sumi-proto`. `netd` (milestone 2) is the protocol's only client. In milestone 1, a test program holding `/dev/net0` through `raw_net = yes` sends an ARP request to QEMU's slirp router and reads the reply.

**Tech Stack:** Rust (`no_std` for the driver and crates, nightly `std` for later services), virtio 1.x modern PCI, QEMU `-netdev user` (slirp), smoltcp (milestone 2).

**Spec:** `docs/superpowers/specs/2026-12-19-sumi-phase11-networking-design.md`

**Names the plan settles (spec leaves them to the builder):** the driver-rules crate is `sumi-netdev`, and the link event is `Link`. An out-of-range slot or length in a well-formed request is `INVALID`, as `block::Io`'s ranges are; `BAD_MESSAGE` is kept for malformed bytes.

## Global Constraints

- Work only in `.worktrees/phase11-net` on `claude/phase11-net`. Never touch other sessions' branches. Merge and push only on the owner's word.
- **No `cargo xtask` at all** until the owner clears a guest run. Host checks are `cargo test -p <crate>` (never `--workspace`). Target code is compile-checked with `cargo check --target x86_64-unknown-none --target-dir target/check-net -p <package>`.
- Subagents use opus or sonnet, never fable. Commit messages carry no model identifiers.
- Only Critical or Important review findings block a task. Minor findings go to the stage's closing fix wave (Task 7).
- `docs/invariants.md` is updated in the task that builds each rule, and each entry stands on its own (rule, why, where, checked by, status).
- Names: drivers keep hardware names (`virtio-net`); services are descriptive (`netd`, `dnsd`); no ink names.
- No uid-0 checks. Authority comes from handles and grants only (N10).
- Every commit goes through AGENTS.md's spec review and code-quality review first.
- Frame limits (spec §5.1): `virtio_net_hdr` is 12 bytes; a frame is 14 to 1514 bytes (no VLAN tag); slot size 2048; one page per queue, at most 128 entries.
- Features (spec §5.1): accept `VERSION_1` (bit 32, required), `MAC` (bit 5) and `STATUS` (bit 16) when offered; refuse every other bit.
- Protocol ordinals: `0x1600` to `0x16ff` for the frame protocol (unused on main at 8ec6025a). `0x1700` (sockets) and `0x1800` (DNS) are reserved for milestones 2 and 3.
- QEMU (spec §6): `virtio-net-pci,netdev=net0,disable-legacy=on,addr=0x7,romfile=` (`romfile=` added later: no network-boot ROM). Checks use `-netdev user,id=net0,restrict=on`; `run` uses `-netdev user,id=net0`.

## Review Focus

1. **A client that dies with frames in flight.** The driver must reset the device before unpinning the pool, so the device never writes into memory the client gave back. The next client must get a working device. Test: `client_close_resets_before_unpin` (Task 2) and the restart step of the guest check (Task 6).
2. **A device that reports nonsense.** A used head that names no slot in flight, a length past the slot, or a frame shorter than the Ethernet header must be counted and dropped without a panic, and must never be delivered. Test: `bogus_rx_completions_are_dropped_and_counted` (Task 2).
3. **A client that lends the same slot twice, names a slot past the pool, or transmits a frame longer than 1514 bytes.** The request must be refused with nothing changed. Test: `slot_ownership_is_enforced` (Task 2).
4. **More slots posted than the queue holds.** The extra slots wait in order and are posted as descriptors free up, never dropped. Test: `rx_beyond_queue_waits_in_order` (Task 2).
5. **A second opener of `/dev/net0`.** It gets `BUSY`, and the first client keeps working. Test: `second_client_is_busy` (Task 2), with the guest check's `netraw` reopening only after its first connection is closed.

---

## Milestone 1: the `virtio-net` driver

### Task 1: The frame protocol (`sumi-proto::netdev`)

**Files:**
- Create: `crates/sumi-proto/src/netdev.rs`
- Modify: `crates/sumi-proto/src/lib.rs` (add `pub mod netdev;` in alphabetical order)
- Test: `crates/sumi-proto/src/tests.rs` (append a `netdev` section)

**Interfaces:**
- Produces, in `sumi_proto::netdev`:
  - Ordinals:
    - `GET_INFO = 0x1600`, `ATTACH_POOL = 0x1601`, `POST_RX = 0x1602` and `TRANSMIT = 0x1603` (requests);
    - `RECEIVED = 0x1610`, `SENT = 0x1611` and `LINK = 0x1612` (events, `txid` 0).
  - Constants: `MAX_BATCH: usize = 64`, `NODE: &str = "net"`.
  - Request messages:
    - `GetInfo` (empty);
    - `AttachPool { slot_size: u32, slots: u32 }` with `HANDLES = 1` (the memory object);
    - `PostRx { slots: Vec<u32> }`;
    - `Transmit { frames: Vec<Frame> }`.
  - Replies and events:
    - `Info { mac: [u8; 6], mtu: u16, link_up: bool, rx_frames: u64, tx_frames: u64, rx_dropped: u64 }` (the reply to `GetInfo`);
    - `Received { frames: Vec<Frame> }`;
    - `Sent { slots: Vec<u32> }`;
    - `Link { up: bool }`.
  - `Frame { slot: u32, len: u16 }`: `len` counts the Ethernet frame only, not the 12-byte header room at the start of the slot.
  - Each message has `encode`/`decode` through the crate's `Body`/`codec!` pattern. `AttachPool`, `PostRx` and `Transmit` are answered by a bare status header.

- [ ] **Step 1: Write the failing tests.** Add them to `crates/sumi-proto/src/tests.rs`:
  - `netdev_messages_round_trip`: each message, with lists of 1 and `MAX_BATCH` entries, decodes back to itself (an empty list means nothing to do, so it is refused, as `input::Events` refuses one).
  - `netdev_lists_are_bounded`: `PostRx` with 0 or `MAX_BATCH + 1` slots is `BAD_MESSAGE` from `encode`, and a hand-built message claiming 0 or 65 entries is `BAD_MESSAGE` from `decode`.
  - `netdev_truncated_and_trailing_bytes_refused`: each message cut by one byte, or with one byte appended, is `BAD_MESSAGE`.
  - `netdev_frame_len_bounds`: the decoder accepts any `u16` length. Range checks belong to the driver (as `block::Io` leaves its ranges to the driver).
  - Extend the crate's existing random-bytes test to the new ordinals.
- [ ] **Step 2: Run them and watch them fail to compile.** `cargo test -p sumi-proto netdev`, expecting an unresolved `netdev` module.
- [ ] **Step 3: Implement `crates/sumi-proto/src/netdev.rs`.** Follow `block.rs` and the list messages that already exist (`alloc::vec::Vec`, a `u8` count, as `input::Events` has, that is checked against `MAX_BATCH` before the loop). The module doc states the slot layout (12 header bytes, then the frame), single-client use, and that `Received`/`Sent`/`Link` are events.
- [ ] **Step 4: Run `cargo test -p sumi-proto` and see everything pass.**
- [ ] **Step 5: Review and commit.** Message: `Phase 11 M1: frame protocol for /dev/net0`.

### Task 2: The driver's rules (`crates/sumi-netdev`)

**Files:**
- Create: `crates/sumi-netdev/Cargo.toml` (`no_std` with `alloc`; depends on `sumi-virtio` and `sumi-proto`), `crates/sumi-netdev/src/lib.rs`, `crates/sumi-netdev/src/arp.rs`, `crates/sumi-netdev/src/tests.rs`
- Modify: root `Cargo.toml` (add `crates/sumi-netdev` to `members` and `default-members`)
- Modify: `crates/sumi-virtio/src/queue.rs`: `SplitQueue::reset(&mut self)` lays the queue out afresh in its own page, as `new` did (page zeroed, every descriptor free, both indices 0), with the test `reset_starts_over_as_new` (a full queue with a used entry pending, reset, then all descriptors free, nothing published, nothing used). `Nic::closed` calls it on both queues, so a new client never meets the old one's indices or lost descriptors (quality review).

**Interfaces:**
- Consumes: `sumi_virtio::queue::{SplitQueue, Buf, PAGE, MAX_SIZE}`, `sumi_virtio::F_VERSION_1`, and Task 1's `sumi_proto::netdev::*`.
- Produces, in `sumi_netdev`:
  - **Constants:**
    - `F_MAC: u64 = 1 << 5`, `F_STATUS: u64 = 1 << 16`
    - `HDR_LEN: usize = 12`, `MIN_FRAME: usize = 14`, `MAX_FRAME: usize = 1514`
    - `SLOT_SIZE: u32 = 2048`, `MAX_SLOTS: u32 = 256`, `QUEUE_SIZE: u16 = 64`
    - `RX: u16 = 0`, `TX: u16 = 1`, `CONFIG_LEN: u32 = 8`, `LINK_UP: u16 = 1`
  - **Feature negotiation:** `pub fn negotiate(offered: u64) -> Option<u64>`. It returns `None` without `F_VERSION_1`, and otherwise `offered & (F_VERSION_1 | F_MAC | F_STATUS)`.
  - **MAC address:**
    - `pub struct Mac(pub [u8; 6])`, with `Display` as `52:54:00:12:34:56`.
    - `Mac::local_from(random: [u8; 6]) -> Mac` sets the locally-administered bit and clears the multicast bit.
  - **Device configuration:** `pub fn config(features: u64, bytes: [u8; 8], random: [u8; 6]) -> (Mac, bool)`.
    - It returns the MAC from bytes 0–5 when `F_MAC` was accepted, and `Mac::local_from(random)` otherwise.
    - `link_up` is bit 0 of the little-endian `u16` at byte 6 when `F_STATUS` was accepted, and `true` otherwise.
  - **The pool:** `pub struct Pool<T> { vmo: T, slot_size: u32, slots: u32, pages: Vec<u64> }`.
    - `Pool::slot_phys(slot) -> Option<u64>`.
    - `slot_size` must divide `PAGE` and be at least `HDR_LEN + MAX_FRAME`, so a slot never crosses a page.
  - **`pub struct Nic<'q, T>`**, the whole state of one device and its one client:
    - `Nic::new(rx: SplitQueue<'q>, tx: SplitQueue<'q>, mac: Mac, link_up: bool) -> Self`
    - `open(&mut self, conn: u64) -> Result<(), Status>`. A second client is `BUSY`.
    - `attach_pool(&mut self, conn: u64, vmo: T, slot_size: u32, slots: u32, pin: impl FnOnce(&T) -> Result<Vec<u64>, Status>) -> Result<(), Status>`. Refused with `INVALID` if a pool is already attached, `slots` is 0 or more than `MAX_SLOTS`, or `slot_size` is bad; `pin`'s error otherwise.
    - `post_rx(&mut self, conn: u64, slots: &[u32]) -> Result<(), Status>`
    - `transmit(&mut self, conn: u64, frames: &[Frame]) -> Result<(), Status>`. The client has written the 12 header bytes (zeros) already; the driver never maps the pool. The whole request is checked before anything changes, so a bad entry refuses all of it with `INVALID`.
    - `pump(&mut self) -> bool`: add waiting rx and tx slots to the queues, and say whether to notify.
    - `complete(&mut self, events: &mut Vec<Event>)`: take used entries from both queues (an unknown head is skipped by the queue; a bad receive length is dropped, counted, and its slot posted again).
    - `closed(&mut self, conn: u64, reset: impl FnOnce() -> bool, release: &mut Vec<T>) -> bool`. Order: `reset()` first (the device stops DMA). If it returns false, nothing else happens: the pool stays pinned, the client stays, and `closed` returns false, so the driver exits and `devd`'s DMA quarantine turns bus mastering off before the frames go. If true, the pool's object goes into `release` for the caller to unpin, every slot's state is dropped, both queues are `reset`, and `closed` returns true. Nothing happens for a connection that is not the client.
    - `queues(&mut self) -> (&mut SplitQueue<'q>, &mut SplitQueue<'q>)`: for bring-up's queue addresses and sizes.
    - `in_flight(&self) -> (usize, usize)`: rx and tx slots lent to the driver (`STOP` waits for tx).
    - `info(&self) -> sumi_proto::netdev::Info`
    - `link(&mut self, up: bool, events: &mut Vec<Event>)`
  - **`pub enum Event { Received(Vec<Frame>), Sent(Vec<u32>), Link(bool) }`**: batches of at most `MAX_BATCH` entries.
  - **`sumi_netdev::arp`** (for the guest check, and reused by `netd`'s tests):
    - `pub fn request(src_mac: Mac, src_ip: [u8; 4], target_ip: [u8; 4]) -> [u8; 42]`
    - `pub fn parse_reply(frame: &[u8]) -> Option<(Mac, [u8; 4])>`: it accepts only EtherType 0x0806, hardware type 1, protocol 0x0800 and opcode 2.

- [ ] **Step 1: Write the failing tests** in `crates/sumi-netdev/src/tests.rs`. Use a fake device built like `crates/sumi-blk/src/tests.rs`'s `Mem`/`Rig`: leaked 4096-aligned pages at fake physical addresses, and a device that walks the real rings.
  - `negotiate_requires_version_1_and_keeps_only_three_bits`: offered `!0` gives `F_VERSION_1 | F_MAC | F_STATUS`, and offered `F_MAC` gives `None`.
  - `config_reads_mac_and_link`: with and without `F_MAC` and `F_STATUS`. The random MAC has bit 0x02 set and 0x01 clear.
  - `pool_slots_never_cross_a_page`: 2048-byte slots map two per page, and `slot_phys(slots)` is `None`. Slot sizes 1000, 4097 and 1500 are refused.
  - `slot_ownership_is_enforced` (Review Focus 3): each of these is `INVALID` with nothing changed:
    - posting a lent slot twice;
    - posting slot `slots`;
    - transmitting a slot held by rx;
    - transmitting a frame of 13 or 1515 bytes;
    - a batch whose last entry is bad (the first entries are not taken either).
  - `rx_beyond_queue_waits_in_order` (Review Focus 4): posting 100 slots on a 64-entry queue puts 64 in the device. As the fake device completes them, the next ones follow in posting order, and every frame comes back exactly once.
  - `frames_round_trip`: transmit 3 frames (the test zeroes their headers, as `netd` will) and the fake device sees them at `slot_phys + 12` with the right lengths, then `Sent` lists them. The device writes 2 frames into posted rx slots and `Received` gives the `(slot, len)` with `len` excluding the header.
  - `bogus_rx_completions_are_dropped_and_counted` (Review Focus 2): a used head that is not in flight, a length below 12 + 14, and a length above the slot are each dropped and counted in `rx_dropped`, and are never delivered. The slot of a short or long frame goes back on the queue.
  - `second_client_is_busy` (Review Focus 5): a second `open` is `BUSY`. Once the first client is `closed`, a new `open` succeeds.
  - `client_close_resets_before_unpin` (Review Focus 1): with rx slots posted and a transmit in the device, `closed` calls `reset` before it puts the pool into `release` (record the order in a `RefCell<Vec<&str>>`), and afterwards `post_rx` refuses without a pool. A new client then attaches a pool and a frame round-trips on the fresh queues.
  - `failed_reset_keeps_the_pool`: `closed` with a `reset` returning false returns false, releases nothing, and the slots stay lent (`in_flight` unchanged).
  - `link_changes_are_events_once`: `link` with the same state is no event; a change is one `Link` event.
  - `random_traffic_never_panics_and_releases_everything`: 10,000 random operations from a seeded xorshift (client requests, device completions with random heads and lengths, closes) never panic. After the last close, `release` holds the pool exactly once.
  - `arp_request_and_reply`: `request` gives a 42-byte frame with broadcast destination, EtherType 0x0806 and opcode 1. `parse_reply` takes a hand-built reply from 52:55:0a:00:02:02 for 10.0.2.2 and refuses opcode 1, a wrong EtherType, and every frame shorter than 42 bytes.
- [ ] **Step 2: Run them and watch them fail.** `cargo test -p sumi-netdev`, expecting missing items.
- [ ] **Step 3: Implement `lib.rs` and `arp.rs`.** Slot state is one array of `enum Slot { Client, RxWaiting, InRx, TxWaiting(len), InTx }` indexed by slot, with a head→slot map per queue, which makes double ownership impossible by construction. Every rx descriptor is one device-writable `Buf` of `slot_size` bytes. Every tx descriptor is one device-readable `Buf` of `12 + len` bytes. The pending queues are `VecDeque`s.
- [ ] **Step 4: Run `cargo test -p sumi-netdev` and see everything pass.**
- [ ] **Step 5: Review and commit.** Message: `Phase 11 M1: sumi-netdev, the virtio-net driver's rules`.

### Task 3: `raw_net` and NET1 in `sumi-config`

**Files:**
- Modify: `crates/sumi-config/src/lib.rs`, following the existing `raw_disk` code:
  - `Key::RawNet`, parsed like `raw_disk`;
  - `node.raw_net`, `key_lines.raw_net`;
  - `NET_HOLDER: &str = "netd"`, `RAW_NET: &str = "/dev/net0"`;
  - `fn check_raw_net(node: &Node, net_holder: bool) -> Result<(), ConfigError>`, called where `check_raw_disk` is.
- Modify: `user/testconf/services.conf`. Add `raw_net = yes` to every node there that keeps `/dev` whole and already has `raw_disk = yes` for that reason: `[supervisor tests]` (line 39), `[service devdemo]` (line 58) and `[service selftest]` (line 112). Check every other shipped and test configuration for a keep of `/dev`, `/dev/net0` or `/`; on 8ec6025a only these three exist (docs/hierarchy.md: "none keeps `/dev` whole but the services boot's tests").
- Modify: `crates/sumi-config/src/tests.rs`. Add `raw_net = yes` beside `raw_disk = yes` in `example_with_raw_disk()` (line 193) on the nodes that keep `/dev`. Extend `shipped_views_keep_no_raw_disk` (line 3517) with the same assertion for `/dev/net0`, or add a twin `shipped_views_keep_no_raw_net`. The fixtures of `raw_disk_yes_only_without_kurafsd` that keep `/dev` (`tree`, `alone`, `child_without`) gain `raw_net = yes` too. `check_raw_net` runs right after `check_raw_disk`, so a node keeping `/dev` with neither key is refused with the disk's message first, and the existing raw-disk tests keep their messages.
- Modify: `docs/hierarchy.md` (a `/dev/net0` row: "the network device, held by `netd`'s view alone (`sumi-config` refuses any other keep of it, below it, of `/dev` or `/`); `raw_net = yes` in test configurations without `netd`"), and `docs/names.md` (rows for `netd` (phase 11), `dnsd` (phase 11) and the `virtio-net` driver)
- Test: the `sumi-config` test module

**Interfaces:**
- Produces: the config key `raw_net = yes|no`, and the rule that no node but `netd` keeps `/dev/net0`, anything below it, `/dev` or `/`, unless it has `raw_net = yes` in a configuration without `netd`. `netd` itself keeps it only as `/dev/net0` exactly, and `raw_net` on `netd` is an error. The keep check applies in **every** configuration, with or without `netd`, exactly as `check_raw_disk`'s does. A configuration without `netd` therefore still needs `raw_net = yes` on each node that keeps `/dev` whole.

- [ ] **Step 1: Write the failing tests.**
  - `raw_net_only_without_netd`: `raw_net` on `netd` is an error; `raw_net` in a configuration with a `netd` node is an error; `raw_net` in a configuration without one passes.
  - `dev_keep_needs_raw_net_even_without_netd`: in a configuration without `netd`, a node keeping `/dev` without `raw_net = yes` is an error, and with it passes.
  - `only_netd_keeps_dev_net0`: in a configuration with `netd`, another node keeping `/dev/net0`, `/dev` or `/` is an error naming that line, and `netd` keeping `/dev/net0` passes.
  - Extend `shipped_configs_load` so every shipped and test configuration still loads. It fails until `services.conf` gets its line.
- [ ] **Step 2: Run `cargo test -p sumi-config raw_net` and watch it fail.**
- [ ] **Step 3: Implement `check_raw_net` by mirroring `check_raw_disk`, and add the config line.** The error texts follow `check_raw_disk`'s, with "network device" for "raw disk".
- [ ] **Step 4: Run `cargo test -p sumi-config` and see everything pass.** Also run `cargo test -p xtask shipped` if xtask's host tests load the configurations; that is a host test, not `cargo xtask`.
- [ ] **Step 5: Add the NET1 entry to `docs/invariants.md`** under a new `## 18. Network (phase 11)` section. It is self-contained and points at `check_raw_net` and the tests above. Status **tested** for the config rule. The single-client half points ahead to `second_client_is_busy`.
- [ ] **Step 6: Review and commit.** Message: `Phase 11 M1: only netd keeps /dev/net0 (raw_net for tests)`.

### Task 4: The `virtio-net` driver program

**Files:**
- Modify: `user/sumi-rt/src/driver.rs`, adding `VirtioCommon::offered_features(&self) -> Result<u64, Error>` and `VirtioCommon::accept_features(&self, features: u64) -> Result<(), Error>`. Their bodies are `virtio-blk`'s `offered_features`/`accept_features`. Leave `virtio-blk` as it is (spec §5.1, revised).
- Create: `user/virtio-net/Cargo.toml` and `user/virtio-net/src/main.rs`
- Modify:
  - root `Cargo.toml` (`members` only: it is a target program);
  - `user/conf/drivers.conf`, adding:
    ```
    [driver virtio-net]
    match = pci:1af4:1041
    program = /boot/bin/virtio-net
    publish = net:/dev/net0
    limits = max_priority:20 frames:512 reserve_frames:256 reserve_kernel_bytes:256K
    stop_wait = 1
    ```
  - *Rebase onto main (20 December 2026):* main's KuraFS 6K-1 had already raised `devd`'s `stop_wait` to 13 for ARM's six drivers, so the 7 → 8 change below is dropped and 13 stays (x86 now needs 10, or 12 with the GPU; `devd_covers_its_drivers` checks it). The driver's `reserve_kernel_bytes` is 256K, not 512K, so that x86 with the GPU stays within `devd`'s 4 MiB reserve (`devd_reserve_covers_its_drivers`: 2016 frames, 3.875 MiB), as the KuraFS stage 6 plan's merge note foresaw. The boot-module tests (`the_boot_module_holds_the_rescue_set`, `the_pin_adds_no_program_to_the_boot_module`) gain `virtio-net`.
  - *(Superseded by the rebase note above: `devd` stays at 13.)* ~~**`devd`'s `stop_wait` goes from 7 to 8**~~ [ruling: it covers its drivers' stop times plus 1, now 2 + 2 + 2 + 1 + 1; a shutdown can take at most 1 s longer]. Change it in `user/conf/services.conf:29`, `user/testconf/login.conf:32`, `user/testconf/kura.conf:18`, `user/testconf/desktop.conf:4` and `user/testconf/arm-boot-services.conf:9`. Keep the ARM one at 7: `arm-boot-services.conf` runs `drivers-arm.conf` (`xtask/src/arm_boot.rs:102`), which gets no `virtio-net` section. Also change the comment `# Waits 7 s … its three drivers' 2 s each, and 1 more.` above the line in `services.conf`, `login.conf` and `kura.conf` (four drivers: 2 + 2 + 2 + 1, and 1 more). The shutdown spec (`docs/superpowers/specs/2026-12-14-sumi-shutdown-design.md`) states `devd` 7 s in §6.4 (lines 296–300), §8 (line 383) and §12 (line 508): add a dated note to each that phase 11 made it 8 s.
  - `crates/sumi-config/src/tests.rs`:
    - `shipped_drivers_conf_loads` (line 2015) expects `["i8042", "rtc", "virtio-blk", "virtio-net"]` and checks `virtio-net`'s match `Pci { vendor: 0x1af4, device: 0x1041 }` and its `publish` of `net:/dev/net0`;
    - `devd_covers_its_drivers` (line 3955) expects `need == 8` and `wait("devd") == 8` *(superseded by the rebase: `need == 10`, `wait("devd") == 13`)*;
    - the reserve comment in `shipped_configs_load` (line 1259, "512 + 64 + 512 frames") gains `virtio-net`'s 256; `reserves_fit` (line 1923, called at 1509 and 1796) must still pass with it inside `devd`'s 2048 (512 + 64 + 32 + 512 + 256 = 1376);
  - `xtask/src/user.rs`, adding a `Program { package: "virtio-net", bin: "virtio-net", toolchain: Toolchain::Stable, embed: None, place: Some((Where::Boot, "bin/virtio-net", In::All)) }` next to `virtio-blk`'s (`In::All` also puts the binary in ARM images, where no driver section starts it; that is harmless and matches `virtio-blk`), and adding the name to `boot_module_is_the_early_set` (near line 2333), whose doc comment "Exactly these ten" (near line 2322) becomes eleven; `arm_early`, cloned from `early`, gains it too, consistently with `In::All`. `arm_boot_programs` (near line 1713) gets no entry.

**Interfaces:**
- Consumes: Task 1's protocol, Task 2's `Nic`, `negotiate`, `config` and `Mac`, plus `sumi_rt::driver::{take_device, holds_no_namespace, Mmio, Irq, Dma, VirtioCommon, raise_priority}` and `sumi_rt::serve::{Server, Handler}`.
- Produces: the node `net` on `outgoing`, bound at `/dev/net0`. Log lines (exact):
  - `net0: mac <mac>, link <up|down>` once up;
  - `net0: client gone; device reset` after a client closes;
  - `net0: <n> frames dropped` at most once a second while drops happen.

  Exit codes: 1 bootstrap or wrong device, 2 bring-up refused, 3 no memory, port or server, 4 the port failed (as `virtio-blk`), 5 a reset after a client left did not finish (the pool stays pinned for `devd`'s quarantine).

- [ ] **Step 1: Write `main.rs`** in `virtio-blk`'s shape:
  - module doc listing bootstrap, bring-up, serving, the loop, `STOP` and the exit codes;
  - the `Bars` and region checks copied from `virtio-blk` (the device is untrusted, NET2);
  - one DMA-pinned memory object of 2 pages for the two queues;
  - feature negotiation through Task 2's `negotiate`;
  - queues `RX` and `TX` of `min(QUEUE_SIZE, offered)` entries, both on MSI-X vector 0, with `config_msix_vector` 0 when `STATUS` was accepted (a link change then interrupts too) and `NO_VECTOR` otherwise;
  - the device configuration read with the `config_generation` retry;
  - the random MAC from `random_get`.

  On client close: `Nic::closed` with a `reset` that runs `sumi_virtio::reset` and returns whether the status read 0. If `closed` returns false, log `net0: reset failed, exiting` and exit 5 with the pool still pinned (the DMA object's quarantine then covers it, X9). Otherwise unpin each released pool, close it, and call the same bring-up function as at start for the next client (ACKNOWLEDGE, DRIVER, features and FEATURES_OK, each queue's size, addresses and MSI-X vector from `Nic::queues`, already laid out afresh, the config vector, enable, DRIVER_OK): a device reset sets the vectors back to `NO_VECTOR`. On every interrupt: complete, pump, and read the link status again (`config_generation` retry), calling `Nic::link` (the config change shares the vector, and no ISR register is read). `STOP`: finish the transmits in flight, then exit 0.
- [ ] **Step 2: Compile-check it.** `cargo check --target x86_64-unknown-none --target-dir target/check-net -p virtio-net -p sumi-rt`, expecting no errors or warnings. `In::All` also builds it for ARM images, so check `--target aarch64-unknown-none` the same way (only the x86 boot runs it; `arm_boot_programs` in `xtask/src/user.rs` near line 1713 gets no entry). If plain `cargo check` cannot build `sumi-rt`, use the `RUSTFLAGS` xtask sets in `xtask/src/user.rs` (`link.rustflags`), not `cargo xtask`.
- [ ] **Step 3: Run the host tests the change touches.** `cargo test -p sumi-netdev -p sumi-proto -p sumi-config`, all passing, including the two updated tests. If xtask host tests list the packages, also run `cargo test -p xtask user`.
- [ ] **Step 4: Add the NET2 and NET3 entries to `docs/invariants.md`.** Status **tested**: the host tests of Task 2 aim at both. NET3 names `client_close_resets_before_unpin`.
- [ ] **Step 5: Review and commit.** Message: `Phase 11 M1: virtio-net driver`.

### Task 5: QEMU networking, the `netraw` check, and the services boot

**Files:**
- Create: `xtask/src/net.rs`, with `pub enum NetProfile { Check, Run }` and `pub fn args(profile: NetProfile) -> [String; 4]`, which returns `["-netdev", "user,id=net0[,restrict=on]", "-device", "virtio-net-pci,netdev=net0,disable-legacy=on,addr=0x7,romfile="]` (`romfile=` added later, see Global Constraints: no network-boot ROM).
- Modify: `xtask/src/qemu.rs`. On the x86 branch of `machine_command`, add `net::args(profile)`. `profile` is `Run` for the commands `cargo xtask run` uses, and `Check` for every boot check and for the SDK launch (`xtask/src/sdk/launch.rs:37` through `base_command`: an automated session, so it gets no outgoing access). Thread it as a new parameter beside `allow_reset`. The ARM branch is unchanged (`-nic none` stays).
- Create: `user/testprogs/src/bin/netraw.rs`
- Modify:
  - `xtask/src/user.rs`: a `netraw` `Program` placed `In::Services`, like `devdemo`.
  - `user/testconf/services.conf`, adding under `[supervisor tests]`:
    ```
    [service netraw]
    parent = tests
    program = /boot/bin/netraw
    restart = never
    raw_net = yes
    ns = /dev/net0 /admin/devices
    ```
  - `crates/sumi-config/src/tests.rs`:
    - `shipped_views_keep_no_raw_disk` (line 3517), and Task 3's `raw_net` twin, gain `("netraw", ["/dev/net0"])`, or whatever form their lists use;
    - the `/admin/devices` holders check (line 2165) expects `["tests", "adminprobe", "selftest", "netraw"]`, in configuration order;
    - `shipped_configs_load`'s exact list of `tests`' children (lines 1456–1467) gains `"netraw"` after `"selftest"`.
  - `docs/hierarchy.md`: the `/dev` row (line 76) also names `netraw`'s keep of `/dev/net0` in the services boot.
  - `xtask/src/main.rs`:
    - add `NET_BOUND` (`devd`: `virtio-net → /dev/net0`) and `NET_UP` (`virtio-net`: `net0: mac 52:54:00:12:34:56, link up`, QEMU's default MAC) to `SERVICES_BOOT`;
    - add `Seen` steps for `netraw`: `arp 10.0.2.2 is at`, then `arp after reopen: 10.0.2.2 is at`, then `arp after restart: 10.0.2.2 is at`;
    - add `("tests", "netraw crashed")` to `SERVICES_BOOT_FAIL_ON`;
    - add `NET_BOUND` and `NET_UP` to the normal boot's steps (every image carries the driver).

**Interfaces:**
- Consumes: Task 4's node and log lines, Task 2's `arp`, `devd`'s control protocol (`sumi_proto::devices`, `Restart`) on `/admin/devices`.
- Produces: the guest check of milestone 1.

`netraw`'s steps:
1. Open `/dev/net0` with `open_wait`, up to 10 s.
2. `GetInfo`, then log `net0 info: mac <mac>`.
3. Make a 16-slot pool of 2048-byte slots, `AttachPool`, and `PostRx` 8 slots.
4. `Transmit` `arp::request(mac, 10.0.2.15, 10.0.2.2)`.
   The 12 header bytes of the slot are zeroed before `Transmit`.
5. Wait up to 5 s for a `Received` that `parse_reply` accepts with sender IP 10.0.2.2, and log `arp 10.0.2.2 is at <mac>`.
6. With 8 rx slots still posted, close the `/dev/net0` connection and its pool, reopen the node (no restart), and repeat steps 3–5, logging `arp after reopen: 10.0.2.2 is at <mac>`. This checks the driver's own reset and fresh queues.
7. Send `Restart { name: "virtio-net" }` on `/admin/devices` while 8 rx slots are posted, close the `/dev/net0` connection, and close and unmap the pool.
8. Reopen `/dev/net0` (`open_wait`, 10 s) with a fresh pool and repeat steps 3–5, logging `arp after restart: 10.0.2.2 is at <mac>`. An `AttachPool` answered `BUSY` (the old DMA object not yet gone) is retried every 100 ms for up to 2 s.
9. Exit 0. Any failure logs its step and exits 1.

- [ ] **Step 1: Write the failing xtask host tests.**
  - `net_args_by_profile`: `Check` contains `restrict=on`, `Run` does not, and both name `addr=0x7` and `disable-legacy=on`.
  - `x86_machine_has_one_virtio_nic`: the x86 QEMU command for a check contains `virtio-net-pci` exactly once, one `-netdev`, no `-nic` and no `e1000`.
  - `arm_machine_has_no_nic`: the ARM command still has `-nic none` and no `virtio-net-pci`.
  - `netraw_runs_in_the_services_boot`: its `Seen` steps and fail-on line exist, and no normal-boot step names `netraw`. This follows `the_demos_run_in_the_services_boot`.
- [ ] **Step 2: Run `cargo test -p xtask net` and watch them fail.**
- [ ] **Step 3: Implement `xtask/src/net.rs`, the `qemu.rs` parameter, `netraw.rs`, the config and the steps.**
- [ ] **Step 3b: Check the existing services-boot steps** that list drivers or count restarts. `selftest`'s `devices_list`, `devices_split`, `grant_once` and `blk_driver_restart_mid_io` must still hold with `virtio-net` present and restarted once by `netraw`. Also grep `xtask/src/main.rs` for every other boot script that expects exact `devd` lines or counts PCI functions, since every x86 check boot now has a NIC. If a step counts drivers or restarts, update its expectation and say so in the commit message.
- [ ] **Step 4: Run `cargo test -p xtask -p sumi-config` (host tests only, all passing).** Then `cargo check --target x86_64-unknown-none --target-dir target/check-net -p testprogs --bin netraw`.
- [ ] **Step 5: Review and commit.** Message: `Phase 11 M1: QEMU user networking and the netraw boot check`.

### Task 6: The guest check (only after the owner clears a guest run)

- [ ] **Step 1: Ask the owner for a guest run.** Name the command (`cargo xtask boot services`, or the services-boot entry `xtask/src/main.rs` names) and how long it takes. Wait for the owner's yes and confirm no other session is using xtask.
- [ ] **Step 2: Run the services boot.** Expect `virtio-net → /dev/net0`, `net0: mac 52:54:00:12:34:56, link up`, `arp 10.0.2.2 is at`, `arp after reopen: 10.0.2.2 is at`, `arp after restart: 10.0.2.2 is at`, and no fail-on line.
- [ ] **Step 3: Run the normal boot.** Expect `NET_UP`, and no `devd` line about an unmatched e1000e function.
- [ ] **Step 4: Fix any failure at its source** (superpowers:systematic-debugging). Rerun the affected host tests and the boot, then review and commit the fix.
- [ ] **Step 5: Update NET2 and NET3's "Checked by" with the boot's steps**, then review and commit.

### Task 7: Milestone 1 close

- [ ] **Step 1: The fix wave.** Apply the minor review findings collected during Tasks 1–6, rerun the affected host tests, then review and commit.
- [ ] **Step 2: Create `docs/superpowers/plans/2026-12-19-sumi-phase11-followups.md`.** Record:
  - moving `virtio-blk` and `virtio-gpu` onto `VirtioCommon`'s feature helpers;
  - the ARM ITS allowlist and `drivers-arm.conf` for a network slot;
  - checksum offload;
  - generalising NET1 from `/dev/net0` to every `/dev/net*` before a second card;
  - specifying in milestone 2's plan how a listen grant reaches a socket's `Bind`;
  - every minor finding deferred.
- [ ] **Step 3: Update the invariants header's "As of" line, and spec §8's milestone 1 status.** Then review and commit.

---

## Milestones 2–5 (outline; each gets a detailed plan, written and reviewed before it starts)

**Milestone 2: `netd`** (spec §5.2–§5.4, NET4–NET8)
- *Detailed plan (20 December 2026):* `2026-12-20-sumi-phase11-m2-netd.md`.
- Vendor smoltcp under `third_party/smoltcp/` byte for byte, then add a `SUMI.md` and a T-entry in invariants.
- Add the one-way stream flag to `stream_create` (kernel, `sumi-abi`, C6 updated, a ktest).
- Add the socket protocol in `sumi-proto::net` (`0x1700`): client-created control channel and streams (spec §5.3), datagram and echo messages, `Error` events.
- Build `crates/sumi-net` (the client; `std`'s fifth crate later) and `user-std/netd`:
  - interfaces `lo` and `net0`, DHCP, `/etc/net.conf`, the poll loop;
  - per-app limits;
  - listen and configure grants through `admin:/admin/net`;
  - the `net_listen` config key;
  - `privd`'s `net.listen` and `net.configure` actions;
  - restart behaviour (driver restart keeps sockets, a fresh pool per driver instance).
- Guest checks: lease, ping 10.0.2.2, loopback TCP, TCP through a `hostfwd` echo server, a refused 0.0.0.0 bind without a grant, a driver restart mid-transfer (left out of milestone 2 Task 10, because D6 keeps `/admin/devices` from test programs in the login configuration; ruling R1 of 21 December 2026 adds it in milestone 3 through a one-time `privd` grant).

**Milestone 3: `dnsd`** (spec §5.5, NET9): `/svc/dns`, `/etc/hosts`, the cache, the resolver against `netd`'s DNS servers, a host-fuzzed parser. (Milestone 2's host tests name the UDP peer set's eviction: the oldest of 64 peers dropped, and a late reply from it refused.) Guest check: a name resolved through a fake DNS server, `dnsfake`, running in the guest on 127.0.0.1:53, with the login test disk's `/etc/net.conf` saying `net0 = dhcp dns 127.0.0.1` (QEMU's `guestfwd` forwards TCP only, so a fake server behind it cannot answer a UDP query; milestone 3 plan, decision 1; spec §6).
  The owner's rulings of 21 December 2026 (spec §3, R1 to R9) put four more items here:
  - R1: `netcheck`'s driver restart mid-transfer; D6 stays. As amended by the owner on 21 December 2026 (milestone 3 plan decision 2): the logged-in `test` runs `devctl restart virtio-net` and the test types the password in the admin box, since `privd` has no box-less mode and `netcheck` has no session.
  - R4: a remembered `privd` approval covers only its exact target (protocol and port for `net.listen`, the driver for `devices.restart`).
  - R6: a listening service exits when its grant's other end closes (`netd` restarted), so `init` restarts it with fresh grants; the client crate reports the close.
  - R9: `handle_info` tells a job's id only when the handle has `READ` (kernel, H9 updated, a ktest).

**Milestone 4: tools** (spec §5.6): `net`, `ifconfig`, `ping`, `nc`, `host`, `fetch` in `user-std/tools`. Each Unix-named one implements a documented subset of the real tool's flags with the same meaning and refuses unknown flags (D7). Guest checks: the spec's §1 success list against forwards.
  The owner's rulings of 21 December 2026 put five more items here:
  - R2: `net` changes the running system only; `net save` (a `Save` request in `sumi-proto`) writes `/etc/net.conf` and fails clearly on a read-only `/etc`; `net` shows when running and saved differ; `Configure` stops saving.
  - R3: answer pings unless `answer_ping = no` in `/etc/net.conf` (smoltcp's `auto-icmp-echo-reply`; NET8 updated).
  - R5: `net renew net0`, a request of its own (`Renew` in `sumi-proto`).
  - R7: traffic to the machine's own addresses is delivered through `lo`.
  - R8: `appd`'s desktop terminal view keeps `/svc/net` (a one-line change in desktop code; coordinate with the desktop sessions).

**Milestone 5: `std::net`** (spec §5.7): `crates/sumi-net` as `std`'s fifth crate (xtask `CRATES`, T2, `SUMI.md`), the overlay files plus a recorded patch selecting the backend, `TcpStream`/`TcpListener`/`UdpSocket`/`lookup_host`. Guest checks: `std-rules`-style tests for TCP, UDP and lookup. The tools move to `std::net` where it fits: `nc` and `fetch`, as its first users (owner's decision of 21 December 2026, in the [follow-ups](2026-12-19-sumi-phase11-followups.md#left-by-milestone-4)). Detailed plan: [`2026-12-22-sumi-phase11-m5-std-net.md`](2026-12-22-sumi-phase11-m5-std-net.md).
