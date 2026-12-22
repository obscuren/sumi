# Phase 11 milestone 4 additions: Fude's `only`, and the network card on ARM

> **For agentic workers:** use superpowers:subagent-driven-development. Steps use checkbox syntax.

**Status (22 December 2026):** closed and merged into main with milestone 4. Tasks 15 to 17 are built and reviewed. The guest checks of Tasks 15 and 16 passed on x86 and aarch64. Task 17's guest step passed on both too.

**Goal:** `only` works in every Sumi terminal and `only net` gives a command the network. The aarch64 QEMU machine has the same `virtio-net` card as x86.

**Why here:** the owner added both to milestone 4 on 21 December 2026, to be planned and built after its planned tasks and before it closes. The ARM card is the QEMU `virt` machine's, not a Raspberry Pi's.

**Spec:** `docs/superpowers/specs/2026-12-19-sumi-phase11-networking-design.md`. The milestone's plan is `docs/superpowers/plans/2026-12-21-sumi-phase11-m4-tools.md`. Its Global Constraints apply here.

## Decisions

1. **`only` keeps what the shell has.** `/boot`, `/sys`, `/bin` and `/svc/accounts` are kept if the shell's own view has them. A desktop terminal's view has no `/boot`, and today every `only` there is refused. A folder the user names is still required.
2. **`net` means the socket and name services.** It adds `/svc/net` and `/svc/dns`, where the shell has them. It never adds `/svc/privilege`, so listening outside loopback and changing network settings stay refused under `only net`. If the session has no network, the command runs without it and Fude says so.
3. **The card sits at PCI slot 7** (`00:07.0`, requester `0x38`), as `drivers-arm.conf` pins every device. Slot 8 stays the export disk's.
4. **The interrupt table is laid out by a pure module,** `kernel/src/arch/aarch64/its/layout.rs`: the devices as pairs of requester and PCI identity, and translation tables packed after the five fixed 64 KiB pages. The KuraFS stage 7 branch makes the same change for the export disk with the same names. Whichever lands second keeps both rows. The disk stays at index 0 and the keyboard at index 1.
5. **`devd` reserves for seven drivers:** 2304 frames, 4352 KiB of kernel memory and a stop wait of 14 s, up from 2048, 4 MiB and 13 s, in every configuration that starts it.
6. **ARM boots check what x86 boots check.** The steps that `guest_steps` and the login boot drop on ARM come back, and the no-card variants go.

## Review Focus

- `only` when the view cannot be read: refused, nothing started.
- `only /tmp` on a system with a network: no socket and no name service.
- An interrupt written late by a stopped `virtio-net` must not reach the next owner of its vector.
- A machine whose controller has only six device ID bits: slots up to 7 still work.
- `cargo xtask run` on ARM with the network driver missing or failed: the system starts, and `net` says there is no card.

### Task 15: `only` and `only net`

**Files:** `fude/src/narrow.rs`, `builtins.rs`, `launcher.rs`, `sumi/launcher.rs`, `sumi/mod.rs`, `fude/tests/`. Then guest steps in `xtask/src/main.rs` (the `fude-net` boot) and `xtask/src/desktop/login.rs` (Suzuri).

- [ ] Failing tests for decisions 1 and 2, at the narrowing and at the launcher with its fake spawner.
- [ ] Read what the shell's view holds from its `/` and `/svc` directories. Compute the kept paths in one place for the launcher, `reach` and the status text.
- [ ] Host tests, and the Sumi-target check on both architectures.
- [ ] Guest steps: `only net -- ping -c 1 127.0.0.1` succeeds, `only /tmp -- ping -c 1 127.0.0.1` finds no network service, and one `only` in Suzuri succeeds.
- [ ] Full-tier reviews, then commit.

### Task 16: `virtio-net` on aarch64

**Files:** `kernel/src/arch/aarch64/its.rs` and `its/layout.rs`; `user/conf/drivers-arm.conf` and every configuration with a `devd`; `crates/sumi-config` tests; `xtask/src/{arm_boot,qemu,main,net_tools,image,user}.rs`.

- [ ] Host tests of `layout.rs`: only the listed requesters are accepted, each with its PCI identity; translation tables and interrupt ranges do not overlap; six device ID bits cover slot 7.
- [ ] The kernel uses the layout and accepts `1af4:1041` at `0x38`.
- [ ] The `[driver virtio-net]` section at `@00:07.0`, and the reserves of decision 5, with the tests that pin them.
- [ ] `arm_boot::command` takes the network profile and adds the card. `boot_devices` stops dropping it. The HVF probe and `boot-check` keep no card.
- [ ] Remove the ARM exceptions in the boot steps, the login boot check, the network tool steps and the image's test hosts.
- [ ] Host tests and both kernel builds.
- [ ] Guest runs: `cargo xtask --arch aarch64 test --boots`, `cargo xtask --arch x86_64 test --boots`, and the ARM kernel tests.
- [ ] Full-tier reviews, then commit.

### Task 17: `netd` resolves next hops itself

**Files:** `user-std/netd/src/` (new `neigh.rs`, `frames.rs` and `onehop.rs`; `device.rs`, `iface.rs`, `sockets.rs`, comments in `udp.rs` and `echo.rs`); NET6, NET8 and a new NET11 in `docs/invariants.md`.

**Decision: smoltcp gets one next hop, and `netd` does the rest.**

1. smoltcp holds `net0`'s address as a `/32`, with a default route through that same address. Every unicast packet then has the same next hop. `netd` gives smoltcp a made-up MAC for it in an ARP reply of its own, queued before the first poll, after every address change and every 30 s. A poll reads frames before it sends, so smoltcp never misses the entry, never asks ARP and never makes a socket wait.
2. The frame device routes each frame sent to the made-up MAC: the destination itself on the network, else the gateway, else dropped. It writes in the real MAC, or holds the frame under its next hop (`neigh.rs`, no system calls).
3. All ARP from the wire ends in the device. It answers requests for our address, because smoltcp with a `/32` ignores them, and probes from 0.0.0.0 (RFC 5227); answers hold at most 4 transmit slots at a time. It takes a reply only for a hop being asked, addressed to us, from a unicast MAC that is not zero, ours or the made-up one. Requests teach it nothing.
4. The `/32` hides the network's broadcast address from smoltcp. The device sends such packets to the broadcast MAC, hands received ones to smoltcp as 255.255.255.255 with the checksums adjusted, and drops frames that claim it as their source.
5. `lo` uses the same means: 127.0.0.1 and our own address as `/32`, one next hop, `lo`'s own MAC. A packet for 127.0.0.2 comes back and is ignored.
6. A held frame belongs to a program (the stamp's app, as in NET6). The device asks the socket table, by protocol, local port or echo identifier, and peer. The reset of a connection a program gave up counts as that program's. Frames of no socket (resets to strangers, echo replies) count as `netd`'s, and DHCP's have a share of their own.
7. A new address, or none, drops what is held. A new gateway with the same address routes it again. A driver restart keeps it, except packets past a program's 32 hops, forgets the known hops and starts the asking over. Our own MAC is written in when a frame leaves.

**Numbers**

| What | Value |
|---|---|
| Asking for a hop | at 0, 1 and 2 s; given up at 3 s, its frames dropped and counted |
| A known hop | good for 60 s; asked again on use after 30 s, the old MAC used meanwhile |
| A known hop that no longer answers | asked three times at most, used to the end of its 60 s, then held for like an unknown one |
| Known hops | 256, beside those with frames waiting for a slot; past that the least recently used goes, whoever used it, and is asked for again at once when needed |
| Held per hop and program | 40 frames (a full UDP socket and a full echo socket; 32 at first, too few for the third test below); past that the program's oldest there goes |
| Held per program | 64 frames, over at most 32 unanswered hops; a frame for a 33rd is dropped |
| Held in all | 1,024 frames, at most 1.6 MB of `netd`'s heap, not charged to a socket; past that the program holding most loses its oldest |
| Hops in the table | 4,096; past that the program asking for most gives one up that only it waits for |

ARP requests and released frames take free transmit slots before smoltcp does.

**Rejected**

- *A made-up MAC per hop, given when a packet is accepted or smoltcp asks (the first proposal).* smoltcp caches 8 hops, and one that drops out is asked for again under its one-a-second limit. In a probe, 12 new hops in one turn took until 3.1 s, and with 8 programs sending to 16 new addresses per 100 ms, an open TCP connection sent nothing in the 57 s after its program wrote. A cache of 1,024 (a Cargo feature) moves that limit and is searched in line for every packet.
- *`netd` only sends the ARP requests* (batch N's option A). Same cache, same limit.
- *smoltcp without Ethernet (`medium-ip`).* Its DHCP client works on Ethernet only.
- *Charging held frames to the socket's buffers.* Every UDP socket would pay for room it rarely uses, and programs could open fewer of them.
- *Remembering when a forgotten hop was last asked for, to keep to one ask a second.* A program that asked for the gateway, reached 280 machines and asked for it again held up another's packets by up to a second, again and again. The choice of a known hop by the program that had it asked for went with it.
- *`Unreachable` for a connect once its hop is given up.* Possible later; a connect ends by its own timeout, as today.

**Tests, red first**

- [x] The probe's table: UDP, TCP and echo to a live address beside one ping left open, a ping a second, and pings to ever new addresses. Never `BUSY`. Also an open connection beside eight scanning programs.
- [x] Six and twelve live hops in one turn all go at once. This replaces the one-a-second expectation in `six_new_neighbours_are_all_reached`.
- [x] 8 echoes and 32 datagrams, empty ones too, wait for an answer to one of the three asks and go out in order; without one they are lost. This replaces `packets_wait_for_a_late_arp_answer`, which waits 20 s.
- [x] Each bound, with a second program unharmed; asks at most one a second and three in all, also when frames were dropped meanwhile.
- [x] ARP: unasked, forged, for another address, our own, broadcast, multicast and zero MACs; requests for our address answered; no growth from any of them.
- [x] Expiry and refresh without a gap; no free transmit slot; frames held over a driver restart with another MAC, down and up, a renewed lease, a new address and a new gateway; DHCP renewal by unicast.
- [x] The network's broadcast address, both ways. `lo`: 127.0.0.1 answers after 90 s beside a ping to 127.0.0.2.
- [x] Guest step in the login boot (passed on both architectures on 22 December 2026): `ping -c 10 -W 1000 10.0.2.99` shows 100 % loss and never `No buffer space available`, and `fetch` right after it reaches a machine nothing went to before.
- [x] Full-tier reviews, then commit (`9502bcf4`).

The milestone's documentation task (Task 13) came after these, so the pages are written once for both architectures.
