# Phase 11: networking (design)

Written 2026-12-19, on main at 8ec6025a (phase 9.11 K planned; Kura stage 4 and shutdown merged).
Branch `claude/phase11-net`. The owner settled the shape in a design talk the same day; those
answers are marked **[decided]**. The rest is the designer's, marked **[ruling]** (with what it
costs if wrong) or **[builder]** (the plan or the implementer decides). Nothing here was built or
run when it was written; claims about the code were read on main at 8ec6025a.

**After the builder check** (2026-12-19, a fresh reader against 8ec6025a). It raised four
questions and two contradictions with the code. The talk or the code answered all of them, and
none is left for the owner. Each is written into its section, marked "(builder check)":
- a TCP half-close and a reset need two streams, one per direction, as the talk said (§5.3);
- every per-socket kernel object is created by the client, so the kernel charges the client's
  job, not `netd`'s (§5.3);
- after a driver crash `netd` never reuses the old frame pool (§5.1);
- the client library becomes `std`'s fifth Sumi crate, recorded under T2 (§5.7);
- `std`'s net backend needs a recorded patch, not only new overlay files (§5.7);
- the milestone 1 test program needs a `raw_net = yes` exception to NET1, as `raw_disk` has (§7).

Related documents: OS design §5.8 and roadmap item 11 (`2026-12-06-os-design.md`); security and
IPC design §2.1, §2.5 (`2026-12-06-security-ipc-design.md`); `docs/invariants.md` (X1–X9, D1–D6,
C6, N10, A6); `docs/names.md`; `docs/hierarchy.md`; `docs/virtio-gpu.md`.

## 1. Intent and why

Sumi has no network. Phase 12 wants `std::net` and TLS, phase 14 wants git and Claude Code, and
every one of those needs TCP sockets and name lookup first. Phase 11 builds the network from the
device up: a virtio-net driver, a network stack service, sockets as handles, DHCP and DNS, the
first tools, and `std::net` on top.

The security design already set two rules this phase must keep (§2.5): the network stack is its
own process and the only holder of the network device, and **nothing listens by default**:
accepting connections needs a handle that allows it. Its first threat, "attacks from outside",
says anything that reaches in over the network must land in a small isolated part of the system.

**Success** looks like this, in a QEMU guest on the owner's Mac:
- `net` shows `net0` with the MAC address, a DHCP lease (10.0.2.15), the gateway and DNS server;
- `ping 10.0.2.2` answers; `host example.com` prints addresses; `fetch -o - http://example.com/`
  prints the page (reworded in milestone 4: `fetch` follows FreeBSD, so without `-o -` a URL with
  no file name saves to `fetch.out`, owner's answer of 21 December 2026);
- `nc -l 127.0.0.1 7000` in one console and `nc 127.0.0.1 7000` in another talk;
- a Rust program using `std::net::TcpStream` fetches a page.

## 2. Goals, non-goals, anti-goals

**Goals**
1. A user-space `virtio-net` driver, started and restarted by `devd` like `virtio-blk`, that
   reads the MAC address and moves raw Ethernet frames.
2. `netd`, the network stack service (smoltcp), the driver's only client.
3. TCP and UDP sockets as handles, shaped so `std` and later the C library can treat a socket
   like a pipe; an ICMP echo socket for `ping`.
4. DHCP (in `netd`) and a DNS resolver (`dnsd`).
5. Tools: `net`, `ifconfig`, `ping`, `nc`, `host`, `fetch`.
6. `std::net` over the same client library.

**Non-goals (this phase)**
- IPv6 [decided: IPv4 first]. vmnet or tap networking [decided: vmnet later]. ~~ARM~~: the
  owner added the card of the aarch64 QEMU machine to milestone 4 on 21 December 2026, and it was
  built there (slot 7, the ITS table in `kernel/src/arch/aarch64/its/layout.rs`). A network card
  on real ARM hardware, such as a Raspberry Pi, stays outside this phase.
- C sockets and a waiting `poll`/`select` in the POSIX layer (phase 13) [decided].
- TLS, HTTPS (phase 12, rustls). An epoll-like readiness API for async Rust (later).
- Remote login (`sshd`): a later design talk. Note for it: `dispd`'s admin box cannot be
  answered over SSH, so remote key approval and the `privd` prompt need their own design.
- Firewall rules beyond the listen rule (§6), routing between interfaces, multiple NICs at once
  (the design allows more than one; only one is tested), offloads (checksum, TSO), multicast.

**Anti-goals** (failure even if it works)
- Any program able to accept connections from outside without a grant.
- A uid-0 check anywhere: authority is a handle or a grant (owner rule; N10).
- A driver bug or restart that loses TCP connections.
- A network client able to exhaust `netd` for everyone else.
- Tests that depend on the host's internet or touch the host's network.

## 3. Decisions from the design talk [decided]

| # | Question | Answer |
|---|---|---|
| D1 | Driver and stack: one process or two? | **Two**: `virtio-net` moves raw frames; `netd` runs smoltcp and is its only client. |
| D2 | Service name | **`netd`**, at `/svc/net` (compared with Redox `smolnetd`, Fuchsia `netstack`, HelenOS `inetsrv`, Hurd `pfinet`, QNX `io-pkt`). |
| D3 | Who may listen? | **Loopback is free; listening where outsiders can reach needs a grant** (from `services.conf` for a service, from `privd`'s admin box for a person). |
| D4 | What is a socket? | **Fuchsia-style: a control channel to `netd` plus kernel streams** (one per direction) for TCP bytes; UDP and echo datagrams as messages on the channel. A shared-memory ring (C) may replace the data path later if throughput ever needs it. |
| D5 | QEMU networking | **User-mode (slirp)**, with two profiles: automated checks `restrict=on` with port forwards; `cargo xtask run` with outgoing access. vmnet later. |
| D6 | DHCP and DNS | **DHCP inside `netd`; DNS in a separate `dnsd`** at `/svc/dns`. IPv4 only; static fallback in `/etc/net.conf`. |
| D7 | Tools | **`net`** (Sumi's own, Fuchsia-style) **and** the Unix names `ifconfig`, `ping`, `nc`, `host`, `fetch` (FreeBSD's name; HTTP only until rustls). A tool with a Unix name implements a documented subset of that tool's real flags with the same meaning and refuses unknown flags. The name `curl` is kept for the real curl. |
| D8 | `std::net` | **Phase 11's last milestone** (moved forward from phase 12). C sockets stay in phase 13. |

### Owner rulings of 21 December 2026 (after milestone 2)

Nine calls milestone 2 left open, each written into the section it changes and built in the
milestone named:

| # | Call | Ruling | Where | Built in |
|---|---|---|---|---|
| R1 | The guest step "driver restart mid-transfer" | `netcheck` gets a one-time `privd` restart grant for `virtio-net` (A6) through a policy line in the login test configuration; D6 stays. Amended by the owner on 21 December 2026 (milestone 3 plan decision 2): `privd` has no box-less mode and `netcheck` has no session, so the logged-in `test` runs `devctl restart virtio-net` and the test types the password in the admin box, as for `i8042` | §8 | 3 |
| R2 | Settings on a read-only system | `net` changes the running system only; `/etc/net.conf` is read at boot; `net save` writes the running settings (a request of its own); the status shows when they differ | §5.6 | 4 |
| R3 | Answering pings | answered, unless `answer_ping = no` in `/etc/net.conf` (default yes) | §5.2 | 4 |
| R4 | Remembered approvals | a remembered `privd` approval covers only its exact target (protocol and port; for `devices.restart`, the driver) | §5.4 | 3 |
| R5 | A DHCP renew | `net renew net0`, a request of its own (`Renew`, a `sumi-proto` change); `net dhcp` on an interface already on DHCP still changes nothing | §5.6 | 4 |
| R6 | Services stranded by a `netd` restart | a listening service exits when its grant's other end closes, and `init`'s restart policy starts it again with fresh grants; `init` restarting a service's dependents is a later design talk | §5.4 | 3 |
| R7 | Connecting to the machine's own address | delivered locally through `lo`, as every other system does | §5.2 | 4 |
| R8 | The desktop terminal's network | `appd`'s desktop terminal view keeps `/svc/net` and `/svc/dns`, as console sessions do; a per-app network permission is a later desktop question | §5.4 | 4 |
| R9 | `handle_info`'s two leaks | the end id counter stays (H9, as Zircon); a job's id is told only when the handle has `READ`, as `job_info` | §5.3 | 3 |

## 4. Approaches considered

- **Driver/stack split.** One process (devd starts `netd` as the driver) is simpler and saves a
  hop per batch, but a driver fault resets every connection and each new NIC means changing
  `netd`. Two processes keep TCP state across a driver restart and let the Pi's Ethernet or Wi-Fi
  drivers plug in behind one frame protocol. The owner picked two (D1).
- **Socket data path.** (A) every read/write a message to `netd` (Redox, Plan 9, QNX, MINIX,
  HelenOS, Hurd): simple, a round trip per call, a socket unlike a pipe. (B) control channel plus
  a kernel byte stream (Fuchsia's channel + `zx_socket`): reads and writes do not wake `netd`
  while the stream has room, and a socket waits, reads and writes like a pipe. (C) a shared ring
  per socket (io_uring, AF_XDP, netmap, Genode packet streams): fastest, the most work. The owner
  picked B (D4); B's client API does not expose the data path, so C can replace it.
- **Listening.** (A) every listener needs a grant: strict, gets in the way of local dev servers.
  (B) Linux: anyone ≥ 1024: any program, a hostile npm package included, can open a port to the
  world. (C) loopback free, outside needs a grant. Picked C (D3).
- **QEMU.** slirp (no root, same on a test machine), tap (needs a kext and root on macOS), vmnet
  (needs root or an entitlement). Picked slirp (D5).
- **DHCP/DNS.** Both in `netd` (least code; resolver growth restarts the service holding every
  connection); both separate (a DHCP client must drive `netd`'s interface through a privileged
  protocol); DHCP in `netd` and DNS apart (Redox: `smolnetd` + `dnsd`). Picked the last (D6).

## 5. The parts

```
 programs (net, ping, nc, host, fetch, std::net users)
     │  /svc/net: control channel per socket (+ stream for TCP)      │ /svc/dns
     ▼                                                               ▼
   netd  (smoltcp: ARP, IPv4, ICMP, UDP, TCP, DHCPv4, loopback)  ◄── dnsd (UDP client of netd)
     │  /dev/net0: frame protocol over a buffer VMO lent by netd
     ▼
   virtio-net  (started by devd: MMIO BARs, one MSI-X vector, a DMA handle)
     │
   QEMU virtio-net-pci ── slirp (10.0.2.2 router, DHCP, 10.0.2.3 DNS)
```

### 5.1 The driver: `virtio-net`

- **Process and authority.** A driver like `virtio-blk` (D1–D5 invariants): `devd` matches
  `pci:1af4:1041` (already inside its modern virtio range 0x1040–0x107f, `user/devd/src/main.rs`
  `VIRTIO_MODERN`) and passes MMIO per memory BAR, one MSI-X interrupt and a DMA duplicate in one
  `device` message. No namespace, no grants, no authority. **Nothing new from the kernel.**
  A `[driver virtio-net]` section in `user/conf/drivers.conf` publishes `net:/dev/net0`.
- **Bring-up.** The order `virtio-blk` uses (`set_up`): reset, ACKNOWLEDGE, DRIVER, features,
  FEATURES_OK read back, then queues, MSI-X vector 0 for both queues (as `virtio-gpu` shares one
  vector between two queues), DRIVER_OK. Device config reads retry on `config_generation`.
- **Features** [ruling]: accept `VERSION_1` (required), `MAC` (bit 5), `STATUS` (bit 16, link
  state) if offered; refuse everything else, in particular `MRG_RXBUF`, `CSUM`, `GUEST_CSUM`,
  the offloads, `CTRL_VQ` and `MQ`. Without `MAC` the driver makes a locally administered random
  MAC (`random_get`) and logs it. Cost if wrong: lower throughput only; offloads can be added.
- **Queues.** receiveq1 (index 0) and transmitq1 (index 1), each a `sumi_virtio::SplitQueue` of
  one page (at most 128 entries). Every buffer starts with the 12-byte `virtio_net_hdr` (with
  `VERSION_1` the header always has `num_buffers`); without `MRG_RXBUF` each receive buffer must
  hold 12 + 1514 bytes (no VLAN tag) [builder: a 2 KiB slot].
- **The device is untrusted** (as D4 for `virtio-blk`): regions fit their BARs, the used ring is
  read at most a queue's worth per call, unknown heads skipped, a reported length clamped to the
  buffer and a frame shorter than the header or longer than the slot dropped and counted.
- **Frame protocol** (new, in `sumi-proto`, `/dev/net0`) [ruling on shape; builder on wire
  numbers]. One client (the second open is `BUSY`, as D3 for input nodes):
  - `GetInfo` → MAC, MTU (1500), link up/down, the driver's counters.
  - `AttachPool { vmo, slot_size, slots }`: `netd` lends one memory object of fixed-size slots;
    the driver pins it on its DMA handle (as `block::AttachVmo`). Slots are owned by exactly one
    side at a time.
  - `PostRx { slots[] }` gives the driver empty slots; the driver answers with `Received
    { (slot, len)[] }` as frames arrive (batched; a slot returns to `netd` with its frame).
  - `Transmit { (slot, len)[] }`; the driver answers `Sent { slots[] }` when the device is done.
    `netd` writes the slot's 12 header bytes (zeros) before it sends `Transmit`, so the driver
    only pins the pool and never maps it (quality review).
  - `Link { up }` pushed when the link changes. The config change shares the queues' MSI-X vector
    and the driver reads no ISR register, so it reads the link status again on every interrupt
    and sends `Link` when it differs.
  - Bounds: any slot of the pool (at most 256) may be lent; slots beyond a queue's size wait in
    order for room; a slot index or length out of range is `INVALID` and changes nothing
    (malformed bytes are `BAD_MESSAGE`).
- **Client close (quality review).** When `netd`'s connection closes, the driver resets the
  device, which stops its DMA, and only then unpins the pool. If the reset does not finish (the
  status does not read 0 within its 100 ms), the driver keeps the pin and exits with an error:
  `devd` then closes the DMA object, whose quarantine turns bus mastering off before the frames
  go (X9, D2). After a good reset the driver lays both queues out afresh (no index, free
  descriptor or chain of the old client survives) and sets the device up again for the next
  client.
- **Restart.** `devd` restarts a crashed driver (D2: DMA quarantine first, the device reset
  before bus mastering). `netd` sees `/dev/net0`'s connection close, marks the link down, keeps
  its sockets, reopens the node when the driver publishes again, and carries on. TCP retransmits
  cover the frames lost in between. **(builder check) A new driver instance gets a new pool.**
  Slots posted to the dead instance stay pinned on its DMA object, and the device may write into
  them until that object's quarantine ends (X9), which can come after `netd` sees the close. So
  `netd` closes its handle to the old pool's memory object and unmaps it at once, and never
  reads or reuses it (its mapping would keep it alive; the kernel frees it when its last pin
  goes, M5). It makes and lends a fresh pool to the next
  instance, whose `AttachPool` can only succeed after the old DMA object is gone (`devd` creates
  the next DMA object first, `Busy` until then, D2/D5).
- **Host-testable core.** A pure crate `crates/sumi-netdev` [builder: name] holds the queue
  and slot bookkeeping over a fake device, in the pattern of `crates/sumi-blk` (fake physical
  memory, a fake device walking the real queue, out-of-order and bogus completions). The feature
  helpers private to `virtio-blk` (`offered_features`, `accept_features`) become methods of
  `sumi_rt::driver::VirtioCommon`, the register access they need lives there [ruling, revised
  while planning]. `virtio-net` uses them; moving `virtio-blk` and `virtio-gpu` onto them is a
  follow-up, left out so that milestone 1 did not touch the drivers other sessions work on.

### 5.2 The stack: `netd`

- **A `std` service** (`user-std/netd`) under its own supervisor node, with smoltcp vendored
  under `third_party/smoltcp/` at one release, byte for byte, with a `SUMI.md` (0BSD licence;
  same rules as T7) [ruling]. `default-features = false` with `proto-ipv4`, `proto-dhcpv4`,
  `socket-tcp`, `socket-udp`, `socket-icmp`, `socket-dhcpv4`, `auto-icmp-echo-reply` (milestone 4,
  R3), `medium-ethernet`, `alloc`.
- **Its view** keeps `/dev/net0` and nothing else of `/dev`; `sumi-config` refuses any other
  view that keeps `/dev/net0`, as it does for `/dev/blk0` (R81). It publishes `/svc/net` (open
  to sessions) and `admin:/admin/net` (only `privd`'s view keeps it, as `/admin/devices`).
- **Interfaces.** `lo` (127.0.0.1/8, smoltcp loopback) and one per frame device, named after its
  node: `/dev/net0` → `net0` [ruling]. Static config, routes and DHCP per interface.
- **One poll loop**, single-threaded [builder: threads], driven by a port: the driver channel,
  each socket's control channel and stream ends, and a smoltcp timer deadline. Each turn: drain
  received frames into smoltcp, move bytes between smoltcp sockets and client streams while room
  allows, poll smoltcp, transmit, re-arm. Nothing blocks on a client: a full client stream stops
  that socket's receive window, never the loop (N5's rule for `nsd`, applied here).
- **DHCP** [decided]: smoltcp's DHCPv4 client on `net0` when `/etc/net.conf` says `dhcp` (the
  default). It installs the address, gateway and DNS servers, renews, and on loss removes them.
  `/etc/net.conf` [ruling on format: `key = value` lines like `console.conf`]:
  `net0 = dhcp` or `net0 = static 10.0.2.15/24 gateway 10.0.2.2 dns 10.0.2.3`; `down` before
  the setting (`net0 = down dhcp`) keeps the interface down (§5.6); `answer_ping = no` stops
  answering pings (R3, below). If DHCP gets no
  answer for 10 s and a static fallback is written, it is used until DHCP answers
  (`net0 = dhcp fallback static …`). `net0 = dhcp dns 127.0.0.1` (milestone 3; one to three
  servers) takes the address, gateway and lease from DHCP and the DNS servers from the line:
  they are shown from the moment the setting applies, before a lease, and stand in for any a
  lease offers; with `fallback static …` after them, the fallback's servers are used once it
  applies. A `Configure` to DHCP (which carries no servers) drops the line's. `/etc` is
  Kura's, so `netd` starts after `kurafsd`, in the second stage of `services.conf`.
- **Echo requests** (ruling R3, milestone 4): `netd` answers pings on every interface unless
  `/etc/net.conf` says `answer_ping = no`; the default is yes. The compile-time feature
  `auto-icmp-echo-reply` answers; with `no`, `netd` drops an echo request before smoltcp sees
  it. A request to a broadcast address is always dropped (NET8).
- **The machine's own addresses** (ruling R7, milestone 4): a connection or datagram to one of
  the machine's addresses (`net0`'s included, not only 127/8) is delivered locally through
  `lo`, never sent on the wire, as on every other system (NET10). (Milestone 2 sends it out
  through `net0`.)
- **Next hops** (milestone 4, `9502bcf4`): `netd` asks for the Ethernet address of the next
  machine itself and keeps the packets that wait for it, instead of smoltcp, so one machine that
  does not answer holds up nobody (NET11).
- **Restart.** If `netd` ends, every socket's channel and stream get peer-closed: clients see a
  reset connection. Its supervisor restarts it; it reopens `/dev/net0` (the driver's single-client
  rule lets the new instance in once the old channel is gone). A listening service's grants
  die with it; the service then exits and is restarted with fresh grants (§5.4, ruling R6).

### 5.3 Sockets as handles [decided shape; builder wire format]

- **The client creates and pays (builder check) [ruling].** The kernel charges a stream to the
  job that created it (C6) and a channel's queued messages to the job that created the channel
  (C5). So every per-socket kernel object is created by the client and one end handed to `netd`:
  `netd`'s job never pays for a client's buffers, and a client that never reads fills only its
  own job. `netd`'s own per-app counts (below) bound only what lives in `netd`'s heap (smoltcp's
  socket buffers, its tables).
- **Opening.** A client creates a channel, opens `/svc/net` and sends `Socket { kind, server_end }`
  with kind `TcpStream`, `TcpListener`, `Udp` or `Echo`. `netd` serves `server_end` as the
  socket's control channel, for the opener's app (the stamp). Closing it closes the socket.
- **TCP: two streams, one per direction (builder check).** On `Connect { addr, port }` the client
  passes the far ends of two streams it created: one `netd` writes what arrived into (the client
  keeps its read end) and one the client writes what to send into (`netd` keeps its read end).
  Each end is narrowed to its one direction at once, as `std`'s pipes are (C6). Then a socket
  really is a pair of pipe ends. `netd` checks every end it is handed: a stream, the one
  direction it needs (rights exact), and the two ends of two different streams, so a client
  cannot make `netd` write into a stream it reads itself:
  - the peer's FIN: `netd` closes its write end once every received byte is in the ring, and the
    client reads end of input (`Ok(0)`);
  - the client's `shutdown(Write)` or `close`: the client closes its write end, and `netd` sends
    FIN once it has drained the ring;
  - a reset, refusal or timeout: `netd` first queues an `Error { kind }` event on the control
    channel, then closes its stream ends. **It never closes them before the event is queued**
    (quality review): if the write fails (the channel's queue full, C1, or the client's job at
    its limit, C5), `netd` keeps the ends open and writes again later: after `ShouldWait` (the
    queue full) when the channel is writable again, after `NoMemory` on a backoff timer (once a
    second, beside smoltcp's own deadline; the timer stops once the event is queued), so the
    loop never spins on it. `PeerClosed` on that write, or any other failure, ends the socket at
    once. A client that never drains its channel only holds its own
    socket open, at a cost in memory, not in `netd`'s time (NET6).
  - the client library drains every queued control message into one error state per socket,
    kept apart from replies (events have txid 0) and shared by every handle of that socket
    (`try_clone`). A reader that meets end of input, or a writer that meets `PeerClosed`, drains
    the channel without waiting and looks at that state: an `Error` turns it into
    `ConnectionReset` (or `ConnectionRefused`, `TimedOut`), and nothing there means a clean end.
    Because the event is queued before the ends close, it is always there by then. Reads and
    writes still wait on the stream alone. The state is per process: a socket handed to
    another process (a child) has its own, and if one drains the `Error` the other sees a
    clean end. Phase 11 hands no socket on; the POSIX layer (phase 13) revisits this.
  - **Cost:** each stream allocates both 64 KiB rings, so two streams hold 256 KiB, half of it
    idle. Milestone 2 adds a `stream_create` flag for a one-way stream that allocates only the
    ring it uses (a small kernel change with its own test and an update of C6) [ruling]. Cost if
    wrong: 128 KiB more per socket, charged to the client.
  - **`handle_info`.** Milestone 2 also adds one kernel call, `handle_info` (syscall 82,
    approved by the owner on 2026-12-20, invariant H9), which tells any handle's kind, rights,
    never-reused id and, for a channel or stream end, its peer's id, so that `netd` can check
    that a listen grant carried in a `Bind` is the other end of a grant channel it holds, and
    `init` can learn a child job's app id before it spawns anything there. Ruling R9
    (milestone 3): a job's id is told only when the handle has `READ`, as `job_info` asks; the
    kernel-wide end id counter, which shows the rate of channel and stream creation, stays
    (H9). Built in milestone 3: through a job handle without `READ`, `handle_info` writes id
    0, with kind, rights and peer unchanged; `init`'s job handles carry `READ`, so its use is
    unaffected.
- **Accept** works the same way: the client sends `Accept { control_end, rx_end, tx_end }` with
  the objects of the new socket, and `netd` answers with the peer's address once a connection
  is there.
- **Listeners.** `Bind { addr, port }`, `Listen { backlog }`, then `Accept` as above.
- **UDP and echo.** Datagrams travel as messages on the control channel (`SendTo { addr, port,
  bytes }`, `Received { addr, port, bytes }`, at most 64 KiB each, C1). `Echo { addr, id, seq,
  payload }` sends an ICMP echo request; replies with that id come back as messages. No socket
  ever sees or sends a raw frame or a raw IP packet. A UDP socket without a listen grant
  accepts datagrams only from an address and port it has sent to (as a stateful firewall
  does): DNS, `send_to` then `recv_from`, and `std`'s patterns work, and nothing outside
  reaches it first (D3, NET4). `Connect` on a UDP socket narrows that to its one peer. A socket
  bound with a listen grant takes datagrams from any sender (spec review). smoltcp's UDP socket
  takes any sender, so `netd` keeps the peers per socket itself: at most the 64 most recent,
  counted in the app's heap share (NET6).
- **Options and queries.** `LocalAddr`, `PeerAddr`, `SetNoDelay`, `SetKeepAlive`, `SetTtl`,
  receive and send buffer sizes within the app's limit [builder: the set `std::net` needs].
- **Limits per app** [ruling; numbers builder]: open sockets (e.g. 256 per app, a total cap), and
  buffer memory charged to the app's allowance; over the limit is `NO_MEMORY`/`BUSY`, never a
  stall of `netd`. Counted by the stamp's app, as every other service counts.
- **Ephemeral ports** 49152–65535, each drawn at random (RFC 6056 simple random selection), probing upward past ports in use; the generator is seeded once from `random_get`.

### 5.4 Who may do what (D3) [decided; mechanics ruling]

| Action | Needs |
|---|---|
| Open a socket, connect out, send UDP, echo | `/svc/net` in the view (every session today; leave it out to narrow a program) |
| Listen (TCP) or bind a fixed UDP port on 127.0.0.1 | nothing more |
| Listen or bind a fixed port on `net0`'s address or on 0.0.0.0 | a **listen grant** for that protocol and port |
| Change interface settings, routes, DNS servers, DHCP, renew a lease, save the settings | a **configure grant**, or the `/admin/net` node |
| Read status (`net`, `ifconfig`), and one's own app's sockets and listen grants (`net sockets`, `net grants`) | `/svc/net` |
| List every app's sockets | the `/admin/net` node. No grant lists them. A person asks `privd` for the action `net.sockets`, which returns a snapshot, as `ps -a` does (owner's answer of 21 December 2026, milestone 4) |

- **Binding 0.0.0.0 without a grant is refused** (`ACCESS_DENIED`) rather than silently bound to
  loopback only [ruling]: the program learns at once why outsiders cannot reach it. Cost if
  wrong: programs that bind 0.0.0.0 by default need a flag to bind 127.0.0.1.
- **A grant** is what `devd`'s restart grant is (D6): a channel `netd` serves, made through
  `/admin/net`'s `Grant { action, app }`, counted for the app that will hold it, good only for
  the named action and app, and gone when closed. A listen grant is shown in `Bind` (as built,
  after the owner's 2026-12-20 ruling that added `handle_info`): the holder passes the grant's
  end with the `Bind` on a socket of the grant's app, `netd` recognises it by its
  `handle_info` peer (the id of a grant end it serves), lets the socket bind the grant's port,
  and hands the end back in the reply, `OK` or a refusal; anything else shown counts as no
  grant. Sockets are made only on plain connections. (Milestone 2's first build, before
  `handle_info`, made a listen grant a connection that took `Socket` instead.) Actions:
  `listen tcp:<port>`, `listen udp:<port>` and `configure <iface>`. A listener bound with a
  listen grant lives as long as its socket; the grant may be kept to listen again (a server
  restarting its listener) until it is closed [ruling].
- **People** get grants from `privd`, which gains the actions `net.listen <proto>:<port>` and
  `net.configure <iface>` (box lines "allow listening on tcp port 8080", "change the network
  settings of net0"), decided by policy and the admin box like every other `privd` action (A6).
  The tools ask `privd` themselves, as `devctl restart` does; no `sudo` is needed [ruling].
  A remembered approval covers only the target the box named, the exact protocol and port
  (ruling R4, milestone 3; `devices.restart` likewise covers only the driver named).
  Built in milestone 3: `privd` remembers `devices.restart`, `net.listen` and `net.configure`
  per action and target (`Wanted::target()`); every other action is still remembered by the
  action alone, and the `net.listen` parser refuses a port with a leading zero.
- **The desktop terminal** (ruling R8, milestone 4): `appd`'s desktop terminal view keeps
  `/svc/net` and `/svc/dns`, as every console session's does (built in milestone 4; a program
  started from the terminal, Doom included, has what the terminal has). Which other
  graphical apps get the network (a per-app permission) is a later desktop question.
- **Services** get listen grants from config: a `net_listen = tcp:22` key in a `[service]`
  section; the supervisor asks for the grant through a scope-holder connection to `/admin/net`
  and hands it to the service at start as a startup handle [builder: who holds the connection;
  the rule is that only configured services get one]. As built (milestone 2 Task 9, after the
  owner's 2026-12-20 ruling): `init` holds the connection, with `netd`, an earlier direct
  child of `init`, publishing `/admin/net` (any other publisher would be the one `init`
  asked). It reads the child's app from its new job with `handle_info` before the spawn, and
  passes one grant per item as startup handles `net_listen`, `net_listen:1`, ... in config
  order; a grant it cannot get fails the start before anything runs. Every start asks again,
  so a restart gets fresh grants. If `netd` restarts, a running service's grants die with it.
  Ruling R6 (milestone 3): the service then exits (the client crate tells it the grant's
  other end closed) and `init`'s restart policy starts it again, so it gets fresh grants;
  `init` re-granting to a running service was not taken. `init` restarting the services that
  depend on a restarted one (Erlang's `rest_for_one`, systemd's `PartOf=`) is a later design
  talk. Phase 11 ships no listening service; a test service exercises the key.
- **Fude's `only net`** (added to milestone 4 by the owner on 21 December 2026) gives one command
  `/svc/net` and `/svc/dns`, and never `/svc/privilege`: it can connect out and listen on
  loopback, and cannot ask for a listen or configure grant (N2).
- **No uid-0 check** anywhere: `netd` decides by the handle a request arrives on (a plain
  `/svc/net` connection, a grant, or the admin node) and the grant a `Bind` shows, never by
  the stamp's uid (N10).
- **Inbound with no listener** is answered with RST (TCP) or dropped (UDP); nothing listens on
  `net0` by default.

### 5.5 DNS: `dnsd`

- A `std` service (`user-std/dnsd`), an ordinary `netd` client with no grant, in the second
  stage after `netd`, publishing `/svc/dns` (a session's view keeps it when bound, as
  `/svc/net`). Each try of a query is its own UDP socket, bound to port 0 (a random ephemeral
  port) and connected to its server (so each try has a random source port, NET9). Request
  `Resolve { name, timeout_ms }` (`timeout_ms` at most 30 000; 0 means 12 s) →
  `Resolved { ttl_s, addrs }` (1 to 16 IPv4 addresses), or a bare status: `NOT_FOUND` (a name
  error, or no A record for the name), `TIMED_OUT` (no server answered in time: every server
  failing or silent ends here, never `UNAVAILABLE`), `UNAVAILABLE` (no server known, at once,
  or `netd` gone), `BUSY` (the app's 8 or all apps' 32 outstanding queries) or `INVALID` (the
  name breaks the name rules) [plan: milestone 3 decisions 5, 7]. Reverse lookup is left out
  [ruling].
- **Sources, in order:** `localhost` (and `*.localhost`) and dotted-quad names, answered at
  once; `/etc/hosts` (its first 64 KiB, re-read at a lookup when its size or modification
  time changed); the cache (bounded, TTL-respecting, negative answers for 30 s); then the
  servers `netd` reports, the first three, each tried 2 s, in order, twice. `netd` sends no
  change notice, so `dnsd` asks `/svc/net`'s status before it serves, on every reconnect,
  before a request when the list is unknown, empty for 1 s (a list asked as `netd` starts is
  empty until its DHCP lease) or older than 5 s, and after a round of tries with no answer
  [plan: decision 8]. If `netd` cannot be reached at start, `dnsd` serves anyway, refusing
  queries that need a server `UNAVAILABLE` until its retry 1 s later finds `netd`. When
  `netd` goes, every pending query is answered `UNAVAILABLE` and `/svc/net` is opened again
  after 1 s, doubling up to 32 s; `dnsd` does not exit [plan: decision 9].
- **Untrusted replies.** A reply must match the query's id, name and server; ids and source
  ports are random; names and compression pointers are bounded and loop-checked; a malformed
  reply is dropped. The parser is host-tested with random input [builder: own parser or a
  vendored no_std crate].
- Limits per app on outstanding queries, and on all of them together below `dnsd`'s own
  per-app socket cap in `netd`, so its socket count is bounded by its own limit, never by
  `netd`'s `BUSY`. `dnsd` holds no grant.

### 5.6 Tools (D7)

All in `user-std/tools`, using the client crate (§5.7), and `std::net` where it fits [ruling]:
`nc` and `fetch` use it since milestone 5, as its first users (owner's
decision of 21 December 2026, in the
[follow-ups](../plans/2026-12-19-sumi-phase11-followups.md#left-by-milestone-4)). Each Unix-named tool's help lists exactly the flags it supports.

- **`net`**: `net` (summary), `net if`, `net route`, `net dns`, `net sockets` (own app's;
  `-a` every app's, through `privd`'s `net.sockets`), `net grants`. Changes: `net dhcp net0`, `net static net0
  10.0.2.15/24 gateway 10.0.2.2 [dns …]`, `net up|down net0`, `net renew net0`, `net save`.
  (`down` before an interface's setting marks it down: `net0 = down dhcp`; an interface is up
  unless marked, and a new setting keeps the mark.)
  - **Changes last until reboot; `net save` keeps them** (ruling R2 of 21 December 2026, which
    replaces the first ruling that every change is written so it lasts). `netd` reads
    `/etc/net.conf` at start; `net dhcp`, `net static` and `net up|down` change the running
    system only and never write the file, as BSD's `ifconfig` beside `rc.conf`. `net save`, a
    request of its own (`Save`, a `sumi-proto` change), writes the running settings to the
    file; on an unwritable `/etc` or a read-only pool it fails with that reason while every
    other change still works. `net` shows when the running settings differ from the file.
    A hand-edited file keeps its comments until the next `net save`.
  - **`net renew net0`** (ruling R5) asks DHCP for a fresh lease now, a request of its own
    (`Renew`, a `sumi-proto` change);
    `net dhcp net0` on an interface already on DHCP still changes nothing.
  - *As built in milestone 4*: `Save` and `Renew` need the configure grant; `Save` writes every
    interface's settings, and is refused while the file read at start was refused. Unsaved
    settings are lost when `netd` restarts. A gateway must be another machine on the address's
    own network, in the file (which is refused whole otherwise), in `Configure` and in the tools;
    a lease's gateway that is not is left unused and logged. Leading zeros in an address are
    refused everywhere.
  - *As built in milestone 2* (until milestone 4): every `Configure` saves first; one whose
    `/etc/net.conf` cannot be saved changes nothing and is answered `UNAVAILABLE`, leaving no
    `net.conf.new`.
- **`ifconfig`**: the BSD/macOS subset: `ifconfig`, `ifconfig -a`, `ifconfig net0`,
  `ifconfig net0 inet 10.0.0.5/24`, `ifconfig net0 inet 10.0.0.5 netmask 255.255.255.0`,
  `ifconfig net0 up|down`, `ifconfig net0 dhcp`. `inet` keeps the gateway and DNS servers.
- **`ping`**: `-c count`, `-i interval`, `-W timeout` (milliseconds), `-s size`; the usual summary.
- **`nc`**: OpenBSD's subset: `nc host port`, `nc -l [addr] port`, `-u`, `-w timeout`, `-z`,
  `-v`, `-N`.
- **`host`**: `host name` prints its addresses.
- **`fetch`**: FreeBSD's subset: `fetch URL` (to a file named after the URL), `-o file` (`-` is
  stdout), `-q`, `-T timeout`; HTTP/1.1 only, redirects followed up to 5 times, `https://`
  refused with a message naming phase 12. An existing file is replaced only once the new one is
  whole.
- The pages for people are `docs/users/networking/network-tools.md` and
  `docs/reference/networking/network-commands.md`.

### 5.7 Client crate and `std::net`

- **One client library** (builder check) [ruling]: the message codec in `sumi-proto` (host-tested),
  the client (open, connect, listen, accept, datagrams, echo, resolve) in a new crate
  `crates/sumi-net` [builder: name] that becomes **`std`'s fifth Sumi crate**. Its sysroot hash
  and `CRATES` list in `xtask/src/std_toolchain.rs` grow by one, recorded in T2 and
  `third_party/rust-std-sumi/SUMI.md`, as `sumi-elf` was added in phase 7.5b. `std::net` is
  built on the same crate, so there is one client, not two. `net`, `ifconfig`, `ping`, `host` and
  `dnsd` go on using the crate itself, for what `std::net` has no calls for.
- **`std::net`** in the `std` overlay: `files/std/src/sys/pal/sumi/net.rs` and
  `files/std/src/os/sumi/net.rs` under `third_party/rust-std-sumi/`, plus a **recorded patch** that
  selects the Sumi backend where upstream chooses it, in `sys/net/connection/mod.rs` (T2 forbids an
  overlay file from replacing an upstream one). `TcpStream` and `TcpListener` over a
  control channel and a pair of stream ends (reads and writes reuse the existing stream code), `UdpSocket` over channel
  messages, `lookup_host`/`ToSocketAddrs` through `/svc/dns`, timeouts, `set_nonblocking`,
  `shutdown`, the address and option getters. Every new or changed overlay file is listed in
  `SUMI.md` (T2).
- **As built in milestone 5.** The client's sockets are shared between threads by `&self`, and
  `split()` is gone. `TcpStream::peek` has a kernel call of its own, `stream_peek`. A plain `bind`
  that is refused looks through the program's untaken `net_listen` start handles;
  `std::os::sumi::net` adds `bind_with_grant` for a grant the program holds itself. IPv4 only: IPv6,
  multicast, broadcast and linger are `Unsupported`, and nothing waits on several sockets at once,
  so async runtimes do not work. Once `netd` has gone, a listener and a UDP socket are
  `NetworkDown` for good, on which a listening service exits (R6), and a connection is
  `ConnectionReset`.

## 6. QEMU and the test profiles (D5)

- **x86 QEMU args** (`xtask/src/qemu.rs`): `-netdev user,id=net0,<profile>` and
  `-device virtio-net-pci,netdev=net0,disable-legacy=on,addr=0x7,romfile=`. The empty
  `romfile=` gives the card no network-boot ROM: Sumi boots from disk, and QEMU refuses to
  start when a card's ROM file is missing, as `efi-virtio.rom` is from the shared QEMU build
  under `third_party-fetched/qemu` (found on the first x86 run after that build became the
  default). Today no NIC flag is passed, so q35 adds its default e1000e: the default NIC
  is switched off explicitly [ruling: by
  defining our own `-netdev`/`-device` and checking with a boot that `devd` logs no unmatched
  e1000e function]. Slot 0x7 is free (0x2, 0x3, 0x6 are taken).
- **Check profile:** `restrict=on` (the guest reaches only slirp's own router, DHCP and DNS
  forwarder, and the forwards a test names), plus `hostfwd=` and `guestfwd=` per test (e.g. a
  host echo server reached as 10.0.2.100:7). No check depends on the internet.
- **ARM** (milestone 4): the aarch64 machine has the same card at the same slot and the same
  profiles. Only `boot-check` and the HVF probe run without it.
- **Run profile:** `cargo xtask run` gets outgoing access (no `restrict`).
- **Boot checks** (each milestone adds its own; the plan names them): the raw-frame check of
  milestone 1 (§8), DHCP and ping to 10.0.2.2, a loopback `nc` pair, DNS answered from a fake
  server, a `fetch` from a host HTTP server behind a forward, `std::net` round trips, a driver
  restart in mid-transfer.
- **The fake DNS server runs in the guest** (milestone 3 plan, decision 1). QEMU's `guestfwd`
  forwards TCP only and a DNS query is UDP, so a fake server behind `guestfwd` cannot answer.
  A test service, `dnsfake`, answers on 127.0.0.1:53 (loopback needs no grant, NET4), and the
  login test disk's `/etc/net.conf` says `net0 = dhcp dns 127.0.0.1` (§5.2): DHCP as before,
  the DNS server set by hand; its `/etc/hosts` says `10.0.2.100 echo.test`. Both are written
  only into the new disks of the login images (xtask's `Seed::etc_files`, milestone 3
  Task 9). The owner's run disk has neither, so `cargo xtask run`
  keeps slirp's forwarder, 10.0.2.3. Cost: no guest check sends a DNS query on the wire
  through `net0`; the owner's `cargo xtask run` is where that is seen.

## 7. Invariants this phase adds (status **design** until built)

The plan names the task that builds each; `docs/invariants.md` gets the entries as they land.
Milestone 4 added two that are not listed here: NET10 (the machine's own addresses are reached
through `lo`, ruling R7) and NET11 (a machine that does not answer holds up nobody). Their text is
in [the invariants](../../invariants.md#18-network-phase-11).

- **NET1. Only `netd` holds the network device.** `/dev/net0` is kept by `netd`'s view alone
  (`sumi-config` refuses any other keep of it, below it, of `/dev` or `/`), and the driver serves
  one client at a time. The one exception (builder check) is a test configuration without `netd`,
  where a node marked `raw_net = yes` may keep it, as `raw_disk = yes` is allowed only in a
  configuration without `kurafsd` (`check_raw_disk`, crates/sumi-config/src/lib.rs).
- **NET2. The device is untrusted input to `virtio-net`.** Regions fit their BARs, the used ring
  is read at most a queue's worth per call, unknown heads are skipped, lengths are clamped, and
  frames shorter than the header or longer than the slot are dropped and counted.
- **NET3. A frame slot has one owner at a time.** A slot lent to the driver is neither read nor
  written by `netd` until it comes back; a slot index or length out of range is refused and
  changes nothing.
- **NET4. Nothing outside the machine reaches a listener without a grant.** Listening or binding
  a fixed port on any address but loopback needs a listen grant for that protocol and port;
  0.0.0.0 without one is refused; with no listener, TCP answers RST. A UDP socket without a
  grant takes datagrams only from addresses it has sent to (§5.3).
- **NET5. `netd` decides by the handle a request arrives on, never by uid.** A plain `/svc/net`
  connection, a grant, or the admin node; configure needs the node or a configure grant, and
  listing every app's sockets needs the `/admin/net` node.
- **NET6. No client can stall `netd` or take more than its app's share.** Every per-socket kernel
  object is created, and so paid for, by the client; sockets and `netd`'s heap per app are bounded; a full client stream closes that socket's receive window and never
  blocks the loop. A socket held open because its client does not drain its control channel
  (§5.3) still counts toward its app's share until it closes.
- **NET7. A driver restart keeps TCP connections; a `netd` restart resets every socket.**
- **NET8. No socket sends or receives a raw frame or raw IP packet.** Echo is the only ICMP a
  client can send, and only replies with its own id reach it.
- **NET9. `dnsd` accepts only replies that match its query** (id, name, server, random source
  port), and a malformed reply never panics it.

## 8. Milestones

1. **The `virtio-net` driver.** The shared feature helpers on `sumi_rt::driver::VirtioCommon` (§5.1); the pure driver
   crate with a fake device; the frame protocol in `sumi-proto`; `user/virtio-net`; the
   `drivers.conf` section; QEMU args and profiles. **Done when** under QEMU the driver comes up,
   logs its MAC address, and a test program holding `/dev/net0` (in the services boot, which
   has no `netd`, through `raw_net = yes`) sends an ARP request for 10.0.2.2 and receives slirp's
   reply from 10.0.2.2; closing and reopening the node without a restart, and a driver restart
   while receive slots are posted, both recover. Host tests cover bring-up, queues, slot ownership and hostile devices.
   *Status (19 December 2026): built on `claude/phase11-net` with its host tests and reviews;
   the guest check (`netraw` in the services boot) waits for the owner's go.*
2. **`netd`**: smoltcp vendored, interfaces, DHCP, the socket protocol (TCP, UDP, echo),
   listen and configure grants, per-app limits, `privd`'s two actions. Done when a guest test
   gets a lease, pings the gateway, and talks TCP over loopback and through a forward.
   *Status (21 December 2026): built on `claude/phase11-net` with its host tests and reviews,
   and merged into main; Task 11's fix wave closes the review minors. The guest check
   (`netcheck` in the login boot) passed: a lease, a ping to 10.0.2.2, TCP over loopback and
   through a `guestfwd` echo, a bind on 0.0.0.0 refused without a grant, and a listener on
   0.0.0.0:7070 with a `net_listen` grant reached through `hostfwd`. Its step "driver restart
   mid-transfer" is left out: a test program cannot restart a driver in the login
   configuration (D6 keeps `/admin/devices` from it); ruling R1 (21 December 2026, amended the same day)
   adds it in milestone 3 through the admin box (the logged-in `test` restarts the driver), and until then `netd` keeping TCP across
   a driver restart is host-tested only (NET7).*
3. **`dnsd`**: hosts, cache, resolver. Done when a name resolves through a fake server.
   Also carries rulings R1 (the restart step, through the admin box), R4 (remembered
   approvals per target), R6 (a listening service exits when its grant dies) and R9
   (`handle_info` tells a job's id only with `READ`).
   *Status (21 December 2026): built on `claude/phase11-m3` with its host tests and reviews,
   Task 10's fix wave included. The guest checks passed on x86 and aarch64 before the fix wave:
   `dnscheck` resolved through `dnsd` and the in-guest fake server (`dnsfake`), the wrong-id
   reply dropped (NET9); R1's restart under `netcheck`'s transfer (x86); R9's ktest on both.
   Closed with all fifteen networking documentation topics; the owner chose to merge it into
   main without a guest run of the fix wave.*
4. **Tools**: `net`, `ifconfig`, `ping`, `nc`, `host`, `fetch`. Done with the success list of §1
   (in the check profile against forwards; the owner tries `run` against the internet).
   Also carries rulings R2 (changes until reboot, `net save`), R3 (answering pings), R5
   (`net renew`), R7 (own addresses through `lo`) and R8 (the desktop terminal's
   `/svc/net` and `/svc/dns`). The owner added two pieces before it closed: Fude's `only net`,
   and the network card of the aarch64 QEMU machine.
   *Status (22 December 2026): closed and merged into main, with the tools, the rulings and both
   added pieces, their host tests and reviews. The boots passed on x86 and on aarch64
   with the card: the login boot with the tools and their changes, `fude-net` and the desktop
   terminal. The fix wave that followed (`96396f59` to `a5a6cea4`) and Task 17 of the additions
   plan (`9502bcf4`: `netd` finds next hops itself, so that one absent machine holds up nobody
   else, NET11) have passed in the boots of both architectures since, last with the final code
   (`9c132226`). Still open: the
   owner's own check against the internet with `cargo xtask run`.*
5. **`std::net`**. Done when `std-rules`-style guest tests pass for TCP, UDP and lookup.
   *Status (22 December 2026): done, with `nc` and `fetch` moved onto it. The guest check, `stdnet`
   in the login boot, passed on x86 and aarch64 (`4ad9f760`).*

## 9. Left to the builder

Wire numbers and message layouts; crate names; slot size and pool size; queue depths; thread
count in `netd`; the per-app numbers; the DNS parser's provenance; how the supervisor holds its
`/admin/net` connection for `net_listen`; the exact `std::net` option set; ordering of tasks
inside a milestone.

## 10. Rulings to check (with their cost if wrong)

- Feature set without offloads (§5.1): cost is throughput only.
- Interface named `net0` after its node, not `eth0` (§5.2): cost is a rename.
- Binding 0.0.0.0 without a grant is refused, not narrowed (§5.4): cost is a flag for programs
  that bind 0.0.0.0 by default.
- Tools ask `privd` for grants (as `devctl`), not `sudo` (§5.4): cost is wording; `sudo net …`
  would also work if root's view kept `/admin/net`, which this design avoids.
- Listen grants kept until closed (§5.4): cost is a server holding a grant longer than one
  listener.
- smoltcp vendored byte for byte (§5.2): cost is a larger tree; it matches T7 and T9.
- Changes last until reboot and `net save` keeps them (§5.6, R2): cost is a setting lost at
  reboot when nobody saved it; `net` shows the difference.
- A listening service exits when `netd` restarts (§5.4, R6): cost is the service's own state;
  its sockets were gone anyway.
