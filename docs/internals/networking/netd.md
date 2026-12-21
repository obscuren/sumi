---
title: "netd: a TCP/IP stack as a service"
description: How netd runs smoltcp, serves sockets, decides who may listen and survives restarts.
audience: internals
subsystem: networking
topic: netd
status: current
verified_at: "f5916cfe25765d0ac8727ca5d834689d533db960"
order: 20
sources:
  - user-std/netd/src/
  - crates/sumi-net/src/
  - crates/sumi-proto/src/net.rs
  - crates/sumi-supervise/src/net_listen.rs
  - user/conf/services-system.conf
  - user/testprogs/src/bin/netcheck.rs
  - third_party/smoltcp/SUMI.md
---

# `netd`: a TCP/IP stack as a service

On most systems the TCP/IP stack lives in the kernel. Every program's
sockets share the kernel's memory, and the kernel decides who may listen on
a port, usually by user ID. Sumi puts the stack in an ordinary process,
`netd`. That raises three questions the kernel used to answer for free. How
does a program's socket reach a process it does not share memory with? How
does one process serve hundreds of sockets without a slow or hostile client
stalling the rest? And who may let the outside world in, when there is no
"root" to ask?

This chapter explains how `netd` answers them, and what happens when the
driver under it or `netd` itself restarts.

**Prerequisites.** You should know TCP and UDP from a programmer's side,
Sumi's handles, channels, streams and ports, and how a service publishes a
path. The [`virtio-net` chapter](virtio-net.md) explains the frame device
`netd` runs on; the [networking overview](../../subsystems/networking/README.md)
introduces the parts.

**After reading this chapter you should be able to:**

- describe a socket as `netd` serves it: a control channel and, for TCP, two
  one-way streams, all made and paid for by the client;
- trace a TCP connection from `TcpStream::connect` to the first byte,
  naming the code and the checks on the way;
- explain listen grants and configure grants, and why `netd` decides by the
  connection a request arrives on rather than by user ID;
- say what survives a driver restart and what a `netd` restart resets, with
  the invariants and tests behind each.

## A stack is a state machine fed with frames and time

A TCP/IP stack is a set of state machines: an ARP cache, an interface with
addresses and routes, and one machine per socket with its buffers and
timers. Feed it a received frame and the current time, and it updates its
state and may produce frames to send. Nothing else drives it.

[smoltcp](../../../third_party/smoltcp/SUMI.md), the stack `netd` runs, is
built exactly so. It has no threads and no clock of its own. The caller
calls `Interface::poll` with a device and a socket set, and asks `poll_at`
when it must call again. `netd` vendors release 0.14.0 byte for byte
(invariant T10) with IPv4, DHCPv4, TCP, UDP, ICMP sockets and Ethernet only.

So the service around it is a loop: wait for something to happen (a frame,
a client's request, a timer), feed smoltcp, move bytes between smoltcp's
sockets and the clients, and sleep until the next event or deadline. The
rest of this chapter is about what wraps that loop.

## The model

`netd` is a `std` service (`user-std/netd`), started by `init` in the second
stage with `restart = always`. Its view keeps `/boot`, `/etc` and
`/dev/net0`, the last an optional keep: on a machine without a card it
starts without one and serves `lo` alone. It publishes `/svc/net` and the
admin node at `/admin/net` (its section in `user/conf/services-system.conf`).

As in `dnsd` and `privd`, the code is split in two. The library
(`user-std/netd/src/lib.rs` and its modules) makes every decision and calls
the kernel only through the `sys::Sys` trait, which the host tests replace
with `sys::Fake`. The program (`user-std/netd/src/program.rs`) implements
`Sys` over `sumi_rt`, runs the port loop and saves `/etc/net.conf`.

- **`iface::Stack`** owns `Lo` and `Net0`: each interface's smoltcp
  `Interface` and its own `SocketSet`, and `net0`'s DHCP client and
  `Addressing`.
- **`iface::Stack`** also owns `device::NetDevice`, the frame device: the
  pool, the slot owners and the unanswered requests
  ([`virtio-net`](virtio-net.md)).
- **`sockets::Table`** owns a `Socket` per `SocketId`: its control channel,
  state, outbox and options.
- **`sockets::Table`** owns `limits::Ledger` and `ends::Held`: each app's
  sockets and buffer bytes, and the ids of the streams `netd` holds an end of.
- **`sockets::Table`** owns `ports::Ephemeral` and the bound ports: the port
  generator, and which socket holds each (protocol, port).
- **`sockets::Table`** owns `access::ListenGrants`: the listen grants `netd`
  serves, by the id of its own end of each.
- **`conns::Conns`** owns an `Access` per connection: what each connection may
  do, and the grants counted per app.

### The port loop

Everything happens on one thread, driven by one port.

```mermaid
flowchart TD
    turn["sockets::turn: Stack::poll, Table::pump<br/>(up to 8 rounds)"]
    refused["Stack::take_refused: let a refusing driver go"]
    arm["Loop::arm: timer to the earliest deadline"]
    wait["port_wait"]
    handle["handle: driver, timer, socket key,<br/>or server (then serve_grants)"]
    drain["up to 64 more packets without waiting"]
    reopen["Loop::reopen: open /dev/net0 again if due"]
    turn --> refused --> arm --> wait --> handle --> drain --> reopen --> turn
```

**Figure 1. One turn of `netd`'s loop.** The turn polls the interfaces and
pumps every socket, lets go of a driver stuck on a refusal, sets the timer
to the earliest deadline, waits on the port, handles the packet and up to 64
more, reopens the frame device if that is due, and starts the next turn.

The timer's deadline is the earliest of smoltcp's `poll_at` for each
interface, the device's retry waits, the socket table's own waits (a write
backing off, a closing connection's linger) and the next reopen of
`/dev/net0`. `netd` never blocks on a client: a reply or event the client's
channel cannot take now waits in the socket's outbox (at most 8, then that
socket's requests wait too), and a datagram that does not fit is dropped and
counted (invariant NET6).

### Connections decide, not user IDs

`netd` tells apart the connections requests arrive on (`conns::Access`,
invariant NET5). It never reads the stamp's user ID.

- **A plain connection**, an open of `""` on `/svc/net`, may send `Socket`
  (for the stamp's app), `GetStatus` and `Sockets` (its own app's).
- **The admin connection**, an open of `""` on the `admin` node, which is
  `/admin/net`, may send `Grant`, `Configure` (any interface), `Sockets`
  (every app's) and `GetStatus`.
- **A listen grant**, made by `Grant { Listen { proto, port }, app }`, takes
  only `GetStatus`. It is shown in a `Bind`, not spoken on.
- **A configure grant**, made by `Grant { Configure { iface }, app }`, takes
  `Configure` for its own interface and `GetStatus`.

Anything else among `Socket`, `Grant`, `Configure` and `Sockets` is
`ACCESS_DENIED`. Only a request is ever answered (`serve::is_request`: a
nonzero `txid` and status `OK`), so a client that joins two of `netd`'s ends
cannot make it answer its own replies forever.

`/admin/net` can mint any grant for any app, so only `privd`'s view keeps it
(`sumi-config` refuses any other); `init` holds it implicitly. People get
grants from `privd` (`net.listen tcp:<port>` and `net.configure <iface>`,
decided by policy and the admin box). Services get listen grants from their
configuration (`net_listen = tcp:N …`), which `init` asks `netd` for before
the service runs (`crates/sumi-supervise/src/net_listen.rs`).

## A socket is a channel and two streams

Sumi follows Fuchsia here (design D4 in the
[networking design](../../superpowers/specs/2026-12-19-sumi-phase11-networking-design.md)).
A socket is a **control channel** to `netd`. A TCP socket adds two **one-way
streams**, kernel byte rings of 64 KiB, one per direction. Requests and
events travel on the channel; bytes travel in the streams. Once a connection
is up, a client reads and writes its streams as it would a pipe, and those
calls do not wake `netd` while the ring has room.

**The client creates and pays.** The kernel charges a stream to the job that
created it and a channel's queued messages to the job that created the
channel (C5, C6). So the client crate, `sumi-net`, creates every per-socket
object and hands `netd` one end. A client that never reads fills only its own
job. `netd`'s own limits bound only what lives in its heap.

**`netd` checks every end it is handed.** A client could hand `netd` both
ends of one stream, or the same end for two sockets, and make it relay bytes
in a loop at its own expense. The kernel call `stream_info` (syscall 81,
invariant C7) tells any stream end's stream id, which end it is, the
stream's flags and the handle's rights, without asking a right.
`ends::check_tcp_ends` requires:

- the receive end (`netd` writes into it) to be end 0 of a one-way stream,
  with `WRITE | WAIT` and no right beyond `DUPLICATE | TRANSFER`;
- the send end (`netd` reads from it) to be end 1 of a one-way stream, with
  `READ | WAIT` and the same limit;
- the two to belong to different streams.

`ends::Held` then refuses any stream `netd` already holds an end of, for any
socket.

## Worked example: a connection to the host echo

The x86 login boot's `netcheck` connects to a host echo server that QEMU
makes appear at 10.0.2.100 port 7 (its step 3). By then `net0` holds the
lease 10.0.2.15/24 with gateway 10.0.2.2. The socket id, the port and the
handle values below are examples; each run differs.

```mermaid
sequenceDiagram
    participant C as netcheck (sumi-net)
    participant N as netd
    participant S as smoltcp (net0)
    C->>N: Socket { kind: TcpStream } + control server end
    Note over N: Ledger::open(app): socket 1 of 64
    N-->>C: OK
    Note over C: two one-way streams: rx (C reads), tx (C writes)
    C->>N: Connect { 10.0.2.100, 7 } + rx end 0, tx end 1
    Note over N: stream_info: one-way, ends 0 and 1<br/>route net0, 64 KiB, port 52 817
    N->>S: tcp::Socket::connect, 75 s handshake timeout
    N-->>C: OK
    S-->>N: ESTABLISHED
    N-->>C: Connected (txid 0)
    C->>N: bytes into tx (a stream write)
    N->>S: send buffer → segments → frames
    S-->>N: echoed segment
    N->>C: bytes into rx (a stream write)
```

**Figure 2. `netcheck` connects to 10.0.2.100:7.** The client asks for a
socket, then sends `Connect` with the far ends of two streams it made.
`netd` checks the ends, charges the buffers, picks a port and starts the
handshake. When the connection is up it sends `Connected`. From then on bytes
go through the streams.

Step by step:

1. `Net::open` opens `/svc/net`: `Conns::open_access` gives the connection
   `Access::Plain`.
2. `TcpStream::connect` creates a channel and sends `Socket { kind:
   TcpStream }` (ordinal 0x1700) with its server end. `Conns::request` sees a
   plain connection and calls `Table::open` with the stamp's app.
   `Ledger::open` counts the socket: at most 64 per app (`NO_MEMORY` past
   that) and 512 in all (`BUSY`). The table watches the channel under the
   key `KEY_BASE + 4 × id`. The reply is `OK`.
3. The client creates two one-way streams. It keeps the read end of the
   receive stream and the write end of the send stream, and sends
   `Connect { addr: 10.0.2.100, port: 7 }` (0x1710) with the other two.
4. `Table::tcp_connect` checks the state is fresh and that exactly two
   handles came, asks `stream_info` of each and applies `check_tcp_ends`.
   `Stack::route` answers `net0`: 10.0.2.100 is not in 127/8 and `net0` has
   an address. The default buffers, 32 KiB each way (`TCP_BUFFER`), are
   charged to the app: 65 536 of its 4 MiB (`BUFFERS_PER_APP`) and of
   24 MiB in all (`BUFFERS_TOTAL`). `Held::admit` records both stream ids.
5. `Table::ephemeral` draws a local port, say 52 817 (see
   [ephemeral ports](#ephemeral-ports)). A smoltcp TCP socket is made with a
   75-second handshake timeout (`CONNECT_TIMEOUT_NS`) and connected, and the
   port is recorded as held. The reply is `OK`; the handshake has only
   started.
6. smoltcp resolves the next hop by ARP and sends the SYN through the frame
   device, as the
   [`virtio-net` worked example](virtio-net.md#worked-example-one-frame-out-one-frame-in)
   shows. When the socket reaches ESTABLISHED, `Table::pump_conn` takes the
   handshake timeout off (an idle connection is never aborted by `netd`) and
   queues a `Connected` event (0x1743, `txid` 0) in the socket's outbox.
   `TcpStream::connect` returns.
7. The client writes a line into its send stream. `Conn::pump` reads it from
   the send end while smoltcp has room, and smoltcp segments it. The echoed
   segment comes back, and `Conn::pump` writes the bytes into the receive end
   while the ring has room.

**What if the client stops reading?** In step 7 the receive ring fills and
the stream write answers `ShouldWait`. `Conn::pump` stops reading that smoltcp
socket and watches the end for `WRITABLE`. smoltcp's receive buffer fills and
the window it advertises closes, so the peer stops sending. Every other
socket goes on (NET6).

**What if the connection fails?** A reset, a refusal or a handshake timeout
is queued as an `Error` event before `netd` closes the stream ends. A client
that reads end of input drains its channel and always finds the event, which
`sumi-net` turns into `Reset`, `Refused` or `TimedOut`. Nothing there means a
clean end. With no route at all, the ends are kept until an `Unreachable`
event is queued.

## Addresses: DHCP, static and the fallback

Interfaces are `lo` and one per frame device, named after its node:
`/dev/net0` becomes `net0`. `net0` exists from the first time a driver
answers the handshake (`Stack::net0_ready`).

`/etc/net.conf` sets how `net0` gets its address (`conf::parse`). With no
file, it uses DHCP. `iface::Addressing` holds the logic, with no smoltcp in
it, so the host tests drive it with a hand-set clock.

- **`static`** applies the address, gateway and DNS servers at once.
- **`dhcp`** runs smoltcp's DHCPv4 client in `net0`'s socket set. Each lease
  is checked before it is used (`check_lease`): its address and gateway must
  be a host's (not 0/8, 127/8 or 224/3), and a DNS server outside the DNS
  rule is left out. A bad lease is logged and ignored. A lost lease removes
  its address, gateway and DNS servers.
- **`dhcp fallback static …`** applies the written fallback after 10 s
  without a lease (`FALLBACK_AFTER_NS`) and keeps it until a lease comes.
- **`dhcp dns D …`** takes the address and gateway from DHCP but the DNS
  servers from the line, shown from the moment the setting applies.
- **`down`** before the setting starts `net0` with no address, no route and no
  DHCP.

The DNS servers in use appear in `netd`'s status, which is how `dnsd` learns
them (see the [`dnsd` chapter](dnsd.md)).

## Loopback

`lo` is its own smoltcp interface with 127.0.0.1/8 and its own socket set,
so nothing bound to one interface is reached through the other. Its device,
`iface::LoopDev`, queues each frame `lo` sends and hands it back at the next
receive, with checksums ignored and a 65 535-byte MTU. A turn polls `lo`
until its queue is empty, at most 16 times (`LO_ROUNDS`); past that
`Stack::poll_at` asks for the next turn at once. So a loopback reply never
waits for an unrelated wake.

`Stack::route` sends 127/8 to `lo` and everything else to `net0` while it has
an address. `net0` never holds a loopback address, and since smoltcp's
`any_ip` is never set it takes no packet for 127/8. A frame arriving on
`net0` from a 127/8 source is dropped before smoltcp sees it
(`forged_loopback`), so a peer on the wire cannot pass as a loopback peer.

## Who may listen: listen grants

Binding on loopback is free: only the machine's own programs reach it.
Binding a fixed port on 0.0.0.0 or `net0`'s address needs a **listen grant**
for exactly that protocol and port (invariant NET4). Without one, `Bind` is
`ACCESS_DENIED`, never quietly narrowed to loopback, so the program learns at
once why outsiders cannot reach it. An address that is not the machine's is
`INVALID`.

A listen grant is a channel `netd` serves. The difficulty is recognising it
when a client shows it. A client could hand any handle and claim it is a
grant. The kernel call `handle_info` (syscall 82, invariant H9) tells a
handle's kind, rights, a never-reused id and, for a channel end, its peer's
id. Ids are fixed at creation and never reused, so a client end whose peer is
the id of a grant end `netd` serves is that grant, and nothing else can be.

```mermaid
sequenceDiagram
    participant P as privd
    participant N as netd
    participant A as an app
    P->>N: Grant { Listen { Tcp, 8080 }, app } on /admin/net
    Note over N: count for app; new channel<br/>server end's id E, adopted<br/>E → (app, tcp:8080)
    N-->>P: OK + client end
    P-->>A: client end (after the admin box)
    A->>N: Bind { 0.0.0.0, 8080 } + client end, on a socket of app
    Note over N: handle_info: channel, peer = E<br/>socket's app = app: Senders::Any
    N-->>A: OK + client end handed back
```

**Figure 3. A listen grant made and shown.** `privd` asks `/admin/net` for a
grant. `netd` counts it for the app, makes a channel, records its own end's
id, serves that end and answers with the other. The app later sends that end
in a `Bind`. `netd` recognises it by its peer id and the socket's app, allows
the bind, and hands the end back.

The rules around it (`access::ListenGrants::shown`, `access::may_bind`,
`Table::bind`):

- A `Bind` carries at most one handle; with more it is `INVALID`.
- The grant counts only on a socket of the app it was made for, so a grant
  handed on to another app opens nothing.
- Channel ends cannot be duplicated, so `netd` hands the end back in the
  reply, `OK` or a refusal, and keeps no copy. The grant is not used up: its
  holder may bind again with it until it closes it.
- A listener bound with a grant lives as long as its socket, the grant closed
  or not. A 0.0.0.0 listener keeps listening sockets on both `lo` and `net0`.
- A UDP socket on an ephemeral port needs no grant, as a client binds, but
  takes datagrams only from the 64 most recent peers it has sent to, or its
  connected peer (`peers::PeerSet`).
- A grant for port 0 is `INVALID`. At most 16 grants are counted per app
  (`GRANTS_PER_APP`, `BUSY` past that); one goes when its channel closes.

## Who may change settings: configure grants

`Configure` changes `net0`'s setting or takes it down or up. It is accepted
on `/admin/net` for any interface, or on a configure grant for its own
interface (another is `ACCESS_DENIED`; NET5). A configure grant's name must be
`net` followed by decimal digits, at most 15 bytes. The name is not checked
against the interfaces `netd` has: a grant for `net1` is made, and its
`Configure` is `NOT_FOUND`. `lo` is fixed (`INVALID`).

`configure::apply` saves the new `/etc/net.conf` first (written as a new file
and renamed over the old) and changes the running stack only if the save
succeeded. A save that fails changes nothing and is answered `UNAVAILABLE`.
So an `OK` always means the change is in the file and lasts across restarts.
A change that changes nothing writes nothing.

## Ephemeral ports

A client socket needs a local port nobody else holds. Handing them out in
order would let an off-path attacker predict the next one, which matters for
`dnsd`'s replies ([NET9](../../invariants.md#18-network-phase-11)).
`ports::Ephemeral` follows RFC 6056's simple random selection over 49152 to
65535 (16 384 ports). Each draw takes the top 32 bits of a xorshift64*
generator modulo 16 384 as a start, then probes upward, wrapping, past ports
in use; only if every port is taken is it `BUSY`. TCP and UDP ports are
counted apart. The generator is seeded once from `random_get` at start (the
table's seed is that value rotated by 32 bits; smoltcp gets its own). It is
not a cryptographic generator; NET4 records that limit.

## Failure and recovery

### The driver restarts

The [`virtio-net` chapter](virtio-net.md#the-driver-restarts) follows the
device side. On `netd`'s side, `Loop::driver` reads `PeerClosed` on the
driver's connection and calls `Stack::driver_gone`:

1. `NetDevice::gone` closes the connection and `netd`'s handle to the pool at
   once and forgets every slot. The log says
   `netd: driver gone; reopening /dev/net0`.
2. While the device is gone, smoltcp gets no transmit token. TCP data stays in
   each socket's send buffer, and `Stack::poll_at` does not ask for a turn at
   once just because smoltcp has frames to send, so the loop does not spin.
3. `Loop::reopen` opens `/dev/net0` again every 200 ms (`REOPEN_NS`). The open
   is sent and its answer comes on the port (`KEY_OPEN`), so sockets,
   `/svc/net` and `STOP` are served meanwhile.
4. On `OK`, `NetDevice::open` lends a fresh pool. When the driver accepts it,
   `Stack::net0_ready` finds `net0` already made, keeps its addresses and
   sockets, and adds one to `driver_restarts`.
5. smoltcp retransmits what was lost, and connections go on (NET7).

A driver that refuses the handshake or a `PostRx` is let go the same way
(`Stack::take_refused`), and the node opened again after 1 s, doubling with
each refusal in a row up to 32 s. The driver's trouble lines are logged at
most 8 per 10 s (`TROUBLE_LOG_MAX`).

### `netd` restarts

If `netd` ends, the kernel closes every handle it held. Every socket's
control channel and stream ends are peer-closed, which `sumi-net` reports as
`Reset` (NET7). Everything in `netd`'s memory is gone: the sockets, the
leases, the counts. `init` starts it again (`restart = always`). The new
instance reads `/etc/net.conf`, opens `/dev/net0` (a `BUSY` answer, while the
driver still serves the old connection, is retried every 200 ms) and asks DHCP
again.

Two kinds of client recover by themselves.

- **`dnsd`** sees its `/svc/net` connection close, answers every pending query
  `UNAVAILABLE`, and opens `/svc/net` again after 1 s, backing off to 32 s.
- **A listening service** loses its grants, which were channels `netd`
  served, and its listeners (`TcpListener::accept` is `Reset`). It watches
  each grant for `SIG_PEER_CLOSED`, and `sumi_net::grant_gone` tells it
  without waiting. It then exits nonzero, and `init`'s restart policy starts
  it again with fresh grants (ruling R6). `init` never re-grants a running
  service.

Any other client sees `Reset` and must open a new socket itself.

## Guarantees and evidence

**Invariants.** [NET4](../../invariants.md#18-network-phase-11) (nothing
outside reaches a listener without a grant), NET5 (decisions by connection,
never by user ID), NET6 (no client can stall `netd` or take more than its
app's share), NET7 (a driver restart keeps TCP connections; a `netd` restart
resets every socket) and NET8 (no raw frames or raw IP packets) cover `netd`.
NET3 covers its side of the frame protocol. [H9](../../invariants.md#1-handles-and-rights)
and [C7](../../invariants.md#3-channels-and-streams) are the kernel calls it
relies on.

The host tests run with
`cargo test --manifest-path user-std/Cargo.toml -p netd --lib` and, for the
client crate, `cargo test -p sumi-net`.

Each claim, then the tests that check it:

- Binding outside loopback needs a grant for the exact protocol and port:
  `bind_needs_a_grant_outside_loopback`.
- A grant is recognised by its peer id, only for its app, and handed back:
  `listen_grant_is_recognised_by_its_peer_and_app`, `grant_is_for_one_action_and_app`,
  `bind_shows_one_handle_and_hands_it_back`.
- A listener outlives its grant; a 0.0.0.0 listener serves `lo` and `net0`:
  `listener_outlives_its_grant`, `wildcard_listener_serves_lo_and_net0`.
- UDP without a grant takes only its peers; forged loopback is dropped:
  `udp_from_unknown_peer_is_dropped`, `forged_loopback_source_on_net0_is_dropped`.
- Configure grants and the admin node: `configure_grant_is_for_its_interface`,
  `grant_is_refused_on_plain_connections_and_grants`, `grants_are_capped_per_app`.
- A change is saved before it is made: `configure_applies_and_writes_the_file`,
  `failed_save_changes_nothing`.
- Per-app and total limits; refused stream ends: `per_app_limits_hold`, `buffers_have_a_total_cap`,
  `connect_refuses_bad_stream_ends`, `stream_ends_held_twice_are_refused`.
- A slow client holds only its own socket: `full_rx_stream_closes_the_window`,
  `error_event_waits_for_room`, `loopback_does_not_stall`.
- Leases are checked; the fallback applies after 10 s: `leases_outside_the_host_rule_are_ignored`,
  `static_fallback_after_10s`, `lease_dns_is_replaced_by_the_lines`.
- Ephemeral ports are not sequential: `ephemeral_ports_are_not_sequential`.
- A driver restart keeps `net0` and is counted; refusals back off: `driver_restart_keeps_net0`,
  `driver_restarts_counts_reattach`, `refused_driver_is_let_go_and_reopened`,
  `refusals_in_a_row_back_off`.
- `netd` gone is a reset; a grant's loss is seen: `netd_gone_is_reset`,
  `accept_after_netd_gone_is_reset`, `grant_gone_after_peer_closed` (sumi-net).

In the guest, the x86 login boot's `netcheck` checks a ping to 10.0.2.2,
loopback TCP, the connection of the worked example, a refused bind on
0.0.0.0:7071 without a grant, a listener on 0.0.0.0:7070 with the grant
`init` asked for (still standing once it listens), and a transfer kept
whole across a driver restart. NET4 and NET7 record the run of 21 December
2026.

**Limits of this evidence.** The `netd` restart half of NET7 has no guest
step. `Configure` through `/admin/net` or a configure grant, saving
`/etc/net.conf` on Kura, `Sockets`, and `privd`'s two actions are checked by
reading only (NET5's status). `init`'s grant calls and `serve_grants` are not
host-tested; the guest check covers them. No shipped service listens yet. The
generator behind ephemeral ports is not cryptographic.

## Alternatives considered

- **A message per read and write.** Redox, Plan 9, QNX and others send every
  socket call to the stack as a message. That is simple, but costs a round
  trip per call, and a socket then behaves unlike a pipe. The channel and
  streams cost a little more to set up and let reads and writes bypass
  `netd` while the rings have room (design D4).
- **A shared ring per socket** (io_uring, netmap, Genode packet streams) would
  be fastest and the most work. `sumi-net` does not expose the data path, so
  it can replace the streams later.
- **Any port at or above 1024 for anyone.** That is Linux's rule, and it lets
  any program, a hostile package included, open a port to the world. Requiring
  a grant everywhere would get in the way of local development servers.
  Loopback free and a grant outside is the middle (design D3).
- **A grant as a connection that makes sockets.** Milestone 2's first build
  did that, because `netd` could not tell which channel a passed handle named.
  `handle_info` let the grant travel in `Bind` instead (owner's ruling of
  20 December 2026).
- **Re-granting a running service after a `netd` restart.** `init` could ask
  for fresh grants and pass them to the running service. Ruling R6 chose the
  simpler exit and restart.

**Scheduled changes.** Milestone 4 builds rulings R2, R3, R5 and R7: a
`Configure` will change the running system only, with `net save` writing
`/etc/net.conf`; `netd` will answer pings unless `answer_ping = no`; `Renew`
will ask DHCP for a fresh lease; and traffic to the machine's own `net0`
address will go through `lo` instead of out of `net0`.

## Summary

The worked example showed a socket as `netd` sees it: a channel the client
made, two streams the client made, each checked before `netd` keeps it, and a
share of `netd`'s memory charged to the client's app. Around that, one loop
feeds smoltcp and never waits on a client; a grant decides who may be reached
from outside, recognised by the kernel's word rather than the client's; and a
driver restart costs a fresh pool and a few retransmits, while a `netd`
restart costs every socket and is designed to be recovered from.

**Implementation.** Start with `main` and `Loop` in
`user-std/netd/src/program.rs`, then `Conns::request` in `conns.rs`,
`Table::open`, `Table::tcp_connect` and `Table::bind` in `sockets.rs`,
`Conn::pump` in `tcp.rs`, `may_bind` and `ListenGrants` in `access.rs`, and
`Stack` in `iface.rs`. The client side is `TcpStream::connect` in
`crates/sumi-net/src/socket.rs`.

**Further reading.**

- RFC 6056, recommendations for transport-protocol port randomization.
- RFC 2131, DHCP.
- The smoltcp documentation for `Interface::poll` and `poll_at`.
- [`virtio-net`: frames across a trust boundary](virtio-net.md), the device
  below.
- [`dnsd`: trusting no reply](dnsd.md), a client of `netd` with no grant.
- The [networking design](../../superpowers/specs/2026-12-19-sumi-phase11-networking-design.md),
  §5.2 to §5.4.
