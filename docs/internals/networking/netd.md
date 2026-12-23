---
title: "netd: a TCP/IP stack as a service"
description: How netd runs smoltcp, serves sockets, finds next hops, decides who may listen and survives restarts.
audience: internals
subsystem: networking
topic: netd
status: current
verified_at: "461c0b692a72fb7d5ca3bdb659723908851fe00f"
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
- say what happens to a packet whose next machine does not answer, and whose
  packets are lost when too many wait;
- explain listen grants and configure grants, and why `netd` decides by the
  connection a request arrives on rather than by user ID;
- say what survives a driver restart and what a `netd` restart resets, with
  the invariants and tests behind each.

## A stack is a state machine fed with frames and time

A TCP/IP stack is a set of state machines: an interface with addresses and
routes, a table of the Ethernet addresses of its neighbours, and one machine
per socket with its buffers and timers. Feed it a received frame and the current time, and it updates its
state and may produce frames to send. Nothing else drives it.

[smoltcp](../../../third_party/smoltcp/SUMI.md), the stack `netd` runs, is
built exactly so. It has no threads and no clock of its own. The caller
calls `Interface::poll` with a device and a socket set, and asks `poll_at`
when it must call again. `netd` vendors release 0.14.0 byte for byte
(invariant T10) with IPv4, DHCPv4, TCP, UDP, ICMP sockets and Ethernet only.
Of the machines above, `netd` runs one itself: the table of neighbours
([Next hops](#next-hops)).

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
`Sys` over `sumi_rt`, runs the port loop, and reads and saves `/etc/net.conf`.

- **`iface::Stack`** owns `Lo` and `Net0`: each interface's smoltcp
  `Interface` and its own `SocketSet`, and `net0`'s DHCP client and
  `Addressing`.
- **`iface::Stack`** also owns `device::NetDevice`, the frame device: the
  pool, the slot owners and the unanswered requests
  ([`virtio-net`](virtio-net.md)). It holds `neigh::Neighbours`, the next hops
  and the packets that wait for one.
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
  (for the stamp's app), `GetStatus`, and `Sockets` and `Grants` (its own
  app's).
- **The admin connection**, an open of `""` on the `admin` node, which is
  `/admin/net`, may send `Grant`, `Configure` and `Renew` (any interface),
  `Save`, `Sockets` (every app's) and `GetStatus`.
- **A listen grant**, made by `Grant { Listen { proto, port }, app }`, takes
  only `GetStatus`. It is shown in a `Bind`, not spoken on.
- **A configure grant**, made by `Grant { Configure { iface }, app }`, takes
  `Configure` and `Renew` for its own interface, `Save` (which writes every
  interface's settings) and `GetStatus`.

Anything else among `Socket`, `Grant`, `Configure`, `Save`, `Renew`,
`Sockets` and `Grants` is `ACCESS_DENIED`. Only a request is ever answered (`serve::is_request`: a
nonzero `txid` and status `OK`), so a client that joins two of `netd`'s ends
cannot make it answer its own replies forever.

`/admin/net` can mint any grant for any app, so only `privd`'s view keeps it
(`sumi-config` refuses any other); `init` holds it implicitly. People get
grants from `privd` (`net.listen tcp:<port>` and `net.configure <iface>`,
decided by policy and the admin box). For `net sockets -a` they get no grant:
`privd` asks `Sockets` itself and hands over the list. Services get listen grants from their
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

The login boot's `netcheck` connects to a host echo server that QEMU
makes appear at 10.0.2.100 port 7 (its step 3). By then `net0` holds the
lease 10.0.2.15/24. The socket id, the port and the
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
   `Stack::route` answers `net0`: 10.0.2.100 is neither in 127/8 nor `net0`'s
   own address, and it is on `net0`'s network. The default buffers, 32 KiB each way (`TCP_BUFFER`), are
   charged to the app: 65 536 of its 4 MiB (`BUFFERS_PER_APP`) and of
   24 MiB in all (`BUFFERS_TOTAL`). `Held::admit` records both stream ids.
5. `Table::ephemeral` draws a local port, say 52 817 (see
   [ephemeral ports](#ephemeral-ports)). A smoltcp TCP socket is made with a
   75-second handshake timeout (`CONNECT_TIMEOUT_NS`) and connected, and the
   port is recorded as held. The reply is `OK`; the handshake has only
   started.
6. smoltcp sends the SYN to the frame device, which finds out where
   10.0.2.100 is, as [Next hops](#next-hops) explains, and hands the frame to
   the driver, as the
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
clean end. With no route at all, an `Unreachable` event is queued at once, and
the ends are kept until it is. A machine that is not there gives no such
event: the connect ends by its handshake timeout.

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
  rule is left out. A gateway outside the lease's own network is logged and
  taken out of the lease (`Stack::take_lease`), so the status shows none and
  `Stack::route` has no way beyond the network. A bad lease is logged and
  ignored. A lost lease removes its address, gateway and DNS servers.
- **`dhcp fallback static …`** applies the written fallback after 10 s
  without a lease (`FALLBACK_AFTER_NS`) and keeps it until a lease comes.
- **`dhcp dns D …`** takes the address and gateway from DHCP but the DNS
  servers from the line, shown from the moment the setting applies.
- **`down`** before the setting starts `net0` with no address, no route and no
  DHCP.

A gateway must be another machine on the address's own network
(`gateway_on_network`). A file that names another is refused whole.

The DNS servers in use appear in `netd`'s status, which is how `dnsd` learns
them (see the [`dnsd` chapter](dnsd.md)).

## Loopback and the machine's own address

`lo` is its own smoltcp interface with its own socket set, so nothing bound
to one interface is reached through the other. Its device, `iface::LoopDev`,
queues each frame `lo` sends and hands it back at the next receive, with
checksums ignored and a 65 535-byte MTU. A turn polls `lo` until its queue is
empty, at most 16 times (`LO_ROUNDS`). Past that `Stack::poll_at` asks for the
next turn at once. So a loopback reply never waits for an unrelated wake.

**TCP on `lo` acknowledges at once.** smoltcp normally delays an ACK by up to 10 ms,
in the hope of sending it with data. On `lo` that goes badly with Nagle's
algorithm, which holds back a segment that is not full until everything sent
before is acknowledged. A full segment on `lo` is about 64 KiB, and a socket's
buffer holds 32 KiB by default, so no segment is ever full. The sender could wait
for an ACK while the receiver waited for its timer, once for each buffer: 256
times for 8 MiB. An ACK on `lo` costs only `netd`'s own time, so `Opts::socket`
turns the delay off there. That covers connections to `net0`'s own address too,
because they go over `lo`. On `net0` it stays. A segment holds at most 1460
bytes there, so much data goes out in full segments, and the receiver
acknowledges at once when more than one is waiting. Nagle's algorithm stays on for both, and a program can turn it
off for its own socket.

`Stack::route` picks the interface:

- `lo` for 127/8, and for the address `net0` has now (ruling R7, invariant
  NET10). Traffic to the machine's own address never reaches the wire.
- `net0` for the rest of its network, and for everything else while it has a
  gateway.
- none otherwise. A connect then ends in `Unreachable`, and a datagram or an
  echo is `UNAVAILABLE`.

`lo` holds `net0`'s address beside 127.0.0.1. `Stack::place_address` puts the
address on `net0`, on `lo` and in the frame device's filters together, and
takes it off all three together. Who may bind is not changed by that:
`may_bind` still treats `net0`'s address as one that others reach.

A frame that arrives on `net0` from a 127/8 source, or from `net0`'s own
address, is dropped before smoltcp sees it (`forged_source`). A peer on the
wire cannot pass as this machine.

**Pings.** smoltcp answers echo requests on both interfaces, unless
`/etc/net.conf` says `answer_ping = no`. Then `drops_echo_request` drops them
first. It always drops one sent to a broadcast address (invariant NET8).

## Next hops

An Ethernet frame needs the Ethernet address of the machine it goes to next:
the destination itself if it is on `net0`'s network, and the gateway
otherwise. ARP finds it. A machine broadcasts "who has 10.0.2.2?", and the one
that has it answers.

smoltcp can do this, but it sends one ARP request a second for the whole
interface, and the socket that is first in line may take every turn. One
packet to an address that nobody has would then keep every program from
reaching any new machine, the gateway included. Any program could do that to
all the others. So `netd` finds next hops itself, and leaves smoltcp nothing
to ask (invariant NET11).

### What smoltcp sees

`onehop::place` gives smoltcp each of an interface's addresses as a `/32`,
alone on its network, with a default route through the first of them. Every
packet for one machine therefore has the same next hop, one of the
interface's own addresses. `OneHop` tells smoltcp where that is, in ARP replies
that `netd` makes itself: first after every change of address, then every
30 s, while smoltcp's entries last 60 s. smoltcp reads frames before it sends
any, so it always knows the address and never asks.

On `net0` the address is made up (`HOP_MAC`, 02:00:00:00:00:fe) and never
reaches the wire. What `netd` shows of the interface, in its status and in
`Stack::route`, comes from its own settings, never from the `/32`.

### The path of a packet

```mermaid
flowchart TD
    out["smoltcp sends a frame to HOP_MAC"]
    route{"Neighbours::route:<br/>next hop of the IP destination"}
    none["no way there:<br/>dropped, counted"]
    send["real address written in,<br/>transmit slot, driver"]
    hold["Neighbours::hold:<br/>waits under its hop and its program"]
    ask["ARP request at 0, 1 and 2 s"]
    lost["3 s: dropped, counted"]
    out --> route
    route -- "none" --> none
    route -- "known" --> send
    route -- "not known" --> hold
    hold --> ask
    ask -- "answer" --> send
    ask -- "no answer" --> lost
```

**Figure 3. A packet finds its next hop.** The frame device looks at the IP
destination of each frame that smoltcp sends. If it knows the next hop's
address it writes that into the frame and sends it. If not, the packet waits
while the hop is asked for, and is sent when the answer comes or dropped after
3 s.

Take the worked example. `NetDevice::send_frame` gets the SYN for 10.0.2.100,
addressed to `HOP_MAC`. `Neighbours::route` says the hop is 10.0.2.100 itself
and that it is not known. `Table::share_of` finds the socket by the packet's
port and peer, and so the program it counts for: `netcheck`. The SYN waits, in
`netd`'s heap and in no transmit slot. `NetDevice::send_waiting` sends an ARP
request. The answer ends in `NetDevice::arp_in`, never in smoltcp.
`Neighbours::answer` records the address, and the SYN leaves with it before
smoltcp sends anything else.

A packet leaves its socket whether its hop is known or not. So a socket is
`BUSY` only while its packets wait for `netd`'s next turn or for a transmit
slot, never because a machine is silent. What is sent to a silent machine is
lost, as on any network, and `ping` shows it as loss.

### Forgetting and asking again

- An answer is good for 60 s (`LIFETIME_NS`).
- A hop used 30 s or more after its answer (`REFRESH_NS`) is asked for again,
  at most three times, while its old address is still used. An open
  connection therefore sees no gap.
- A hop that no longer answers is used to the end of its 60 s. After that it
  is like one never known.
- 256 known hops are remembered (`KNOWN_MAX`), beside those with packets
  waiting. Past that the least recently used goes, whoever used it. The next
  packet to it asks again at once and waits for one answer, no longer.

While a hop is in the table it is asked for at most once a second. The asking
starts over early only with another network, gateway or driver.

### Bounds, and whose packet is lost

What waits is `netd`'s memory, so it is bounded and counted by program
(`neigh::Share`). A program here is one app number, what the protocol page
calls an app. A packet belongs to the app of the socket that sent it. The
reset of a connection that a program gave up is still that program's. Packets
of no socket, such as echo replies and resets to a port nobody has, are
`netd`'s own. The DHCP client has a share of its own, so that it reaches its
server whatever else waits.

The bounds are for one program and one hop, for one program, and for all of
them together. Their values, and what is dropped past each, are in
[the protocol's reference](../../reference/networking/net-service-protocol.md#machines-that-do-not-answer).
The reasons:

- **For one hop, 40 packets.** That is what a full UDP socket (32) and a full
  echo socket (8) hold together.
- **For one program, 64 packets and 32 hops not known yet.** A program that
  sends to more than 32 silent machines loses its own packets, also those to
  new machines that would answer. It never costs another program anything.
- **In all, 1,024 packets.** Here the program with most loses its oldest, so
  one that sends little is not the one to pay.
- **In the table, 4,096 hops.** At 32 for each program, 4,096 / 32 = 128
  programs must ask at once to fill it. It takes somewhat fewer when the table
  also holds known hops.

When the table is full and a packet needs a new hop, `Neighbours::give_up_one`
makes room.

1. It looks at the hops that only the program that asked for them waits for.
   Of these it gives up one of the program that asks for most, if that
   program asks for more than the sender does.
2. If there is no such hop, the least recently used known hop that nothing
   waits for goes.
3. If there is none either, the new packet is dropped.

So a program that waits for nothing takes its hop from one that waits for much.

The packets take at most 1.6 MB and the full table about 1 MB, charged to no
socket.

### What ARP is believed

ARP has no proof of who answers. `netd` believes as little as it can. It takes
an address only from a reply addressed to this machine, from a hop it is
asking for, and only if it is one machine's address (not broadcast, multicast,
zero, its own or the made-up one). Requests teach it nothing, so forged frames
cannot fill the table. Whoever answers first for a hop asked for is still
believed. That is a limit of ARP itself.

The device answers requests for the machine's own address, since smoltcp on
its `/32` would not. That includes the probes with which another machine
checks that an address is free (RFC 5227). Answers hold at most 4 of the 32
transmit slots at a time (`ANSWERS_MAX`), so a flood of requests leaves the
rest to the programs.

### Broadcasts

On its `/32` smoltcp does not know the network's broadcast address, 10.0.2.255
here. The device sends a packet for it to every machine. A received one is
handed on as sent to 255.255.255.255, with its checksums adjusted
(`frames::to_all_ones`), after the filters have seen it as it came. One that
names the broadcast address as its source is dropped.

### On `lo`

`lo` works the same way with its own Ethernet address. A packet to an address
of 127/8 that is not the machine's, such as 127.0.0.2, comes round once and is
ignored. It holds up nothing.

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

**Figure 4. A listen grant made and shown.** `privd` asks `/admin/net` for a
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

A `Configure` changes the running system and never the file (ruling R2). A
change therefore lasts until `netd` starts again, at the latest at the next
boot. `configure::Settings` keeps the running settings beside what `netd` read
from `/etc/net.conf` at its start, and the status says how the two stand
(`Settings::file_state`). A change that changes nothing does nothing: `Dhcp`
on an interface that uses DHCP keeps its lease.

- **`Save`** writes the running settings of every interface to
  `/etc/net.conf`, as a new file renamed over the old. It is refused while the
  file read at the start was refused, so the defaults never overwrite what
  somebody wrote by hand. A save that fails changes nothing that runs, and
  carries its reason (`Failed`).
- **`Renew`** drops the lease and asks DHCP for a new one (ruling R5). It needs
  a running DHCP client, and is `INVALID` on a fixed address or an interface
  that is down.

A `netd` that started without a card answers `Configure { net0, Up }` by
ending with exit code 7, so that `init` starts it again and it looks for the
card once more.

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
   Packets that wait for a next hop are kept, and the asking stands still.
3. `Loop::reopen` opens `/dev/net0` again every 200 ms (`REOPEN_NS`). The open
   is sent and its answer comes on the port (`KEY_OPEN`), so sockets,
   `/svc/net` and `STOP` are served meanwhile.
4. On `OK`, `NetDevice::open` lends a fresh pool. When the driver accepts it,
   `Stack::net0_ready` finds `net0` already made, keeps its addresses and
   sockets, and adds one to `driver_restarts`. Every known hop is forgotten,
   and what waits is routed and asked for again within the same bounds
   (`Neighbours::restart`). The card's own address is written into each packet
   as it leaves, so a card with another address does no harm.
5. smoltcp retransmits what was lost, and connections go on (NET7).

A driver that refuses the handshake or a `PostRx` is let go the same way
(`Stack::take_refused`), and the node opened again after 1 s, doubling with
each refusal in a row up to 32 s. The driver's trouble lines are logged at
most 8 per 10 s (`TROUBLE_LOG_MAX`).

### `netd` restarts

If `netd` ends, the kernel closes every handle it held. Every socket's
control channel and stream ends are peer-closed, which `sumi-net` reports as
`Reset` (NET7). Everything in `netd`'s memory is gone: the sockets, the
leases, the counts, and settings changed but not saved. `init` starts it again (`restart = always`). The new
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
  service. A service on `std::net` cannot watch its grants. It exits when
  `accept`, or a call on a UDP socket, is `NetworkDown`.

Any other client sees `Reset` and must open a new socket itself.

## Guarantees and evidence

**Invariants.** [NET4](../../invariants.md#18-network-phase-11) (nothing
outside reaches a listener without a grant), NET5 (decisions by connection,
never by user ID), NET6 (no client can stall `netd` or take more than its
app's share), NET7 (a driver restart keeps TCP connections; a `netd` restart
resets every socket), NET8 (no raw frames or raw IP packets), NET10 (traffic to
the machine's own address stays inside) and NET11 (a silent next hop holds up
only what is sent to it) cover `netd`.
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
- A change leaves the file alone; a save writes it, or changes nothing:
  `configure_does_not_write_the_file`, `save_writes_the_running_settings`,
  `save_refused_after_a_refused_file`, `failed_save_changes_nothing`.
- The machine's own address stays inside: `tcp_to_own_address_stays_local`,
  `udp_to_own_address_stays_local`, `forged_own_source_on_net0_is_dropped`.
- A silent hop holds up only its own packets, for datagrams, echoes and
  connects: `an_absent_hop_holds_up_nobody_else`,
  `an_open_connection_outlasts_a_scan`, `packets_wait_for_an_answer_to_three_asks`,
  `a_connect_to_an_absent_address_times_out`.
- Each program loses only its own waiting packets:
  `a_full_share_is_its_own_programs_loss`, `a_waiting_packet_is_its_programs`,
  `a_scan_that_is_answered_locks_out_nobody`,
  `a_random_walk_keeps_the_table_right`.
- smoltcp never asks, and forged ARP teaches nothing:
  `smoltcp_never_asks_after_idling_or_without_slots`,
  `forged_arp_answers_are_ignored`, `a_flood_of_arp_requests_leaves_the_slots`.
- Waiting packets outlast a driver restart:
  `held_packets_outlast_a_driver_restart`.
- Per-app and total limits; refused stream ends: `per_app_limits_hold`, `buffers_have_a_total_cap`,
  `connect_refuses_bad_stream_ends`, `stream_ends_held_twice_are_refused`.
- A slow client holds only its own socket: `full_rx_stream_closes_the_window`,
  `error_event_waits_for_room`, `loopback_does_not_stall`.
- TCP on `lo` never waits for a delayed ACK, and `net0` keeps the delay:
  `loopback_bulk_never_waits_for_a_delayed_ack`, `only_lo_acknowledges_at_once`.
- Leases are checked; the fallback applies after 10 s: `leases_outside_the_host_rule_are_ignored`,
  `status_shows_no_gateway_that_cannot_be_used`,
  `static_fallback_after_10s`, `lease_dns_is_replaced_by_the_lines`.
- Ephemeral ports are not sequential: `ephemeral_ports_are_not_sequential`.
- A driver restart keeps `net0` and is counted; refusals back off: `driver_restart_keeps_net0`,
  `driver_restarts_counts_reattach`, `refused_driver_is_let_go_and_reopened`,
  `refusals_in_a_row_back_off`.
- `netd` gone is a reset; a grant's loss is seen: `netd_gone_is_reset`,
  `accept_after_netd_gone_is_reset`, `grant_gone_after_peer_closed` (sumi-net).

In the guest, the login boot's `netcheck` checks a ping to 10.0.2.2,
loopback TCP, the connection of the worked example, a refused bind on
0.0.0.0:7071 without a grant, a listener on 0.0.0.0:7070 with the grant
`init` asked for (still standing once it listens), and a transfer kept
whole across a driver restart. The same boot then changes the settings with
`net`, through `privd` and a configure grant, saves them and renews the lease.
It passed on x86 and on aarch64 on 22 December 2026. The invariants and the
[open items](../../superpowers/plans/2026-12-19-sumi-phase11-followups.md)
record the runs.

The next hops of this chapter came after those boots. The login boot has run
its step for them since, on both architectures and on the same day: ten pings
to 10.0.2.99, which nobody has, were all lost and none was refused, and the
`fetch` right after them reached 10.0.2.101.

ACKs without a delay on `lo` came later still. The login and `fude-net` boots passed
with them on x86 and on aarch64 on 23 December 2026. The
[guest network checks](../../engineering/networking/guest-network-checks.md#phase-12-23-december-2026)
have the times before and after. No boot holds a limit on them.

**Limits of this evidence.** The guest step for next hops sends ten packets to
one hop, so it reaches none of the bounds of the next-hop table. The `netd`
restart half of NET7 has no guest step. In no guest is the saved file read by a
later start, does a save fail, or is `Configure`, `Renew` or `Save` sent on
`/admin/net` itself (NET5's status). `init`'s grant
calls and `serve_grants` are not host-tested; the guest check covers them. No
shipped service listens yet. The generator behind ephemeral ports is not
cryptographic.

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
- **Leaving next hops to smoltcp, with a larger table.** It would still ask
  once a second for everyone. Giving smoltcp a made-up address per hop has the
  same limit whenever a hop drops out of its table.
- **Remembering when a forgotten hop was last asked for**, to keep strictly to
  one ask a second. A program that reached hundreds of machines could then
  delay another's packets by up to a second, again and again. A forgotten hop
  is asked for at once instead. To have one forgotten takes 256 others, so this
  cannot flood the network.

## Summary

The worked example showed a socket as `netd` sees it: a channel the client
made, two streams the client made, each checked before `netd` keeps it, and a
share of `netd`'s memory charged to the client's app. Around that, one loop
feeds smoltcp and never waits on a client; a machine that does not answer costs
only the packets sent to it; a grant decides who may be reached
from outside, recognised by the kernel's word rather than the client's; and a
driver restart costs a fresh pool and a few retransmits, while a `netd`
restart costs every socket and is designed to be recovered from.

**Implementation.** Start with `main` and `Loop` in
`user-std/netd/src/program.rs`, then `Conns::request` in `conns.rs`,
`Table::open`, `Table::tcp_connect` and `Table::bind` in `sockets.rs`,
`Conn::pump` in `tcp.rs`, `may_bind` and `ListenGrants` in `access.rs`,
`Stack` in `iface.rs`, and for next hops `NetDevice::send_frame` in `device.rs`
and `Neighbours` in `neigh.rs`. The client side is `TcpStream::connect` in
`crates/sumi-net/src/socket.rs`, and how a socket's threads share its control
channel is in `control.rs` beside it.

**Further reading.**

- RFC 6056, recommendations for transport-protocol port randomization.
- RFC 826, ARP, and RFC 5227, address conflict detection.
- RFC 2131, DHCP.
- The smoltcp documentation for `Interface::poll` and `poll_at`.
- [`virtio-net`: frames across a trust boundary](virtio-net.md), the device
  below.
- [`dnsd`: trusting no reply](dnsd.md), a client of `netd` with no grant.
- The [networking design](../../superpowers/specs/2026-12-19-sumi-phase11-networking-design.md),
  §5.2 to §5.4.
