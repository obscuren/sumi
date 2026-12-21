---
title: The /svc/net protocol
description: Connections, ordinals, layouts, statuses, limits and grants of netd's socket protocol.
audience: reference
subsystem: networking
topic: net-service-protocol
order: 30
sources:
  - crates/sumi-proto/src/net.rs
  - crates/sumi-proto/src/header.rs
  - crates/sumi-proto/src/lib.rs
  - crates/sumi-proto/src/tests.rs
  - user-std/netd/src/conns.rs
  - user-std/netd/src/serve.rs
  - user-std/netd/src/access.rs
  - user-std/netd/src/configure.rs
  - user-std/netd/src/sockets.rs
  - user-std/netd/src/limits.rs
  - user-std/netd/src/ends.rs
  - user-std/netd/src/tcp.rs
  - user-std/netd/src/udp.rs
  - user-std/netd/src/echo.rs
  - user-std/netd/src/ports.rs
  - user-std/netd/src/peers.rs
  - user-std/netd/src/iface.rs
  - user-std/netd/src/tests.rs
status: current
verified_at: "f5916cfe25765d0ac8727ca5d834689d533db960"
---

# The /svc/net protocol

This page gives the message contract of `netd` at revision `f5916cfe` (phase 11,
milestones 1 to 3). The codec is `sumi_proto::net`, and `netd` decides what each
connection may do. Programs reach the protocol through the `sumi-net` crate. `std::net`
is scheduled for milestone 5.

This page does not cover the frame protocol on `/dev/net0` (`sumi_proto::netdev`,
ordinals `0x1600` to `0x1612`). Only `netd` may open that node (invariant NET1). The
protocol belongs to the driver's internals.

## Messages

Every message starts with a 16-byte header of four little-endian fields:

| Field | Type | Meaning |
| --- | --- | --- |
| `txid` | u32 | Nonzero in a request, copied into its reply. 0 in an event. |
| `ordinal` | u32 | The message kind (tables below). A reply keeps its request's ordinal. |
| `status` | i32 | `OK` (0) in requests and events. In a reply, the outcome. |
| `flags` | u32 | Reserved, must be 0. |

A reply that fails, or that has no body, is the header alone. A decoder refuses with
`BAD_MESSAGE` any message with the wrong ordinal, nonzero flags, a short body or bytes
left over.

| Field type | Encoding |
| --- | --- |
| Integers | Little-endian. Ports are host numbers, u16. |
| `Ipv4` | 4 bytes in network order (`[10, 0, 2, 15]` is 10.0.2.15) |
| `bool` | 1 byte, 0 or 1. Anything else is `BAD_MESSAGE`. |
| `Option<T>` | A `bool`, then `T` when it is 1 |
| Endpoint | `Ipv4`, then the u16 port |
| `str8` | A u8 length, then that many UTF-8 bytes |
| `blob` | A u32 length, then that many bytes |
| DNS list | A u8 count of 0 to 3, then that many `Ipv4` |

`netd` answers only requests, meaning messages with a nonzero `txid` and status `OK`.
Anything else is ignored, and the handles it carried are closed. This holds on every
connection and socket (invariant NET5).

## Connections and who may send what

`netd` decides by the connection a request arrives on and by the grant a `Bind` shows. It
never looks at the sender's uid (NET5). Socket and grant limits count against the app in
the kernel's stamp.

| Connection | How it is made | Accepts |
| --- | --- | --- |
| Plain | An open of `""` on `/svc/net`, without the `NODE` flag | `Socket`, `GetStatus`, `Sockets` (the sender's app only) |
| Admin | An open of `""` on `admin:/admin/net`, without `NODE`. Among views, only `privd`'s keeps the node. `init` also holds a connection, to ask for services' grants. | `Grant`, `Configure` (any interface), `Sockets` (every app), `GetStatus` |
| Listen grant | The client end returned by a listen `Grant` | `GetStatus` only. The end is shown in `Bind`. |
| Configure grant | The client end returned by a configure `Grant` | `Configure` for its interface, `GetStatus` |
| Socket control channel | The channel end handed over in `Socket` or `Accept` | The socket requests below |

Opening any other path on `/svc/net` is `NOT_FOUND`. An open sent on an existing
connection, grants included, is `UNSUPPORTED`. On a connection, a `Socket`, `Grant`,
`Configure` or `Sockets` request that the connection may not send is `ACCESS_DENIED`.
Any other ordinal is `UNSUPPORTED`. Apart from the handle an accepted `Socket` keeps,
`netd` closes every handle that a request on a connection carries.

## Ordinals

The protocol owns the block `0x1700` to `0x17FF`.

| Ordinal | Request | Reply | Where |
| --- | --- | --- | --- |
| `0x1700` | `Socket` | Status header | Plain connection |
| `0x1701` | `GetStatus` | `StatusReply` | Any connection |
| `0x1710` | `Connect` | Status header | Socket |
| `0x1711` | `Bind` | Status header, handle returned | Socket |
| `0x1712` | `Listen` | Status header | Socket |
| `0x1713` | `Accept` | `Accepted` (later) | Socket |
| `0x1714` | `SendTo` | Status header | Socket |
| `0x1715` | `Echo` | Status header | Socket |
| `0x1716` | `LocalAddr` | `LocalAddrReply` | Socket |
| `0x1717` | `PeerAddr` | `PeerAddrReply` | Socket |
| `0x1718` | `SetOption` | Status header | Socket |
| `0x1719` | `Shutdown` | Status header | Socket |
| `0x1740` | `Received` | (event) | Socket |
| `0x1741` | `EchoReply` | (event) | Socket |
| `0x1742` | `Error` | (event) | Socket |
| `0x1743` | `Connected` | (event) | Socket |
| `0x1780` | `Grant` | Status header, 1 handle on `OK` | Admin |
| `0x1781` | `Configure` | Status header | Admin, configure grant |
| `0x1782` | `Sockets` | `SocketList` | Plain, admin |

## Statuses

| Name | Value | Typical meaning here |
| --- | --- | --- |
| `OK` | 0 | Done |
| `INVALID` | −3 | Wrong state, wrong handle count, unusable stream end, address out of range |
| `ACCESS_DENIED` | −5 | The connection may not send this, or no grant covers this bind |
| `NO_MEMORY` | −6 | The app's share of sockets or buffers is used up, or a kernel allocation failed |
| `NOT_FOUND` | −100 | No such path or interface |
| `UNSUPPORTED` | −102 | Unknown request, or a request that does not apply to this socket kind |
| `UNAVAILABLE` | −103 | No route, or `/etc/net.conf` could not be saved |
| `BAD_MESSAGE` | −106 | The message does not decode |
| `BUSY` | −107 | A total limit is reached, the port is taken, or a queue is full |

A kernel error that `netd` meets while serving a request is passed through as its own
code, from −1 to −12.

## Limits

| Constant | Value | Status past it |
| --- | --- | --- |
| Sockets per app | 64 | `NO_MEMORY` |
| Sockets in all (`MAX_SOCKETS`) | 512 | `BUSY` |
| Socket buffer memory per app | 4 MiB | `NO_MEMORY` |
| Socket buffer memory in all | 24 MiB | `BUSY` |
| Grants per app | 16 | `BUSY` |
| Replies and events queued per socket | 8 | No request is read until the client drains its channel |
| `Accept`s waiting per listener | 32 | `BUSY` |
| `MAX_BACKLOG` | 32 (minimum 1) | `BAD_MESSAGE` |
| `MAX_DATAGRAM` (codec) | 65,507 bytes | `BAD_MESSAGE` |
| UDP payload per send | 16,384 bytes on `lo`, 1,472 on `net0` | `INVALID` |
| `MAX_ECHO_PAYLOAD` | 1,472 bytes | `BAD_MESSAGE` |
| `MAX_IFACES` | 4 | (codec bound) |
| `IFACE_NAME_MAX` | 15 bytes (minimum 1) | `BAD_MESSAGE` |
| `MAX_DNS` | 3 | `BAD_MESSAGE` |
| `MAX_PREFIX` | 32 | `BAD_MESSAGE` |
| Ephemeral ports | 49152 to 65535, drawn at random | `BUSY` when none is free |

Buffer charges per socket:

| Socket | Charge |
| --- | --- |
| TCP | 64 KiB by default (32 KiB each way). This is charged at connect, and for each listening socket a listener keeps (2 per interface, or fewer when the backlog is smaller). |
| UDP | 36,864 bytes per interface it serves |
| Echo | About 24 KiB per interface it has sent on |

## Plain connection requests

### Socket

Body: `kind` u8. 1 is `TcpStream`, 2 is `TcpListener`, 3 is `Udp`, 4 is `Echo`.
Carries exactly one handle, the server end of a channel the client created. `netd`
serves it as the socket's control channel. Closing the client end closes the socket.

| Status | Cause |
| --- | --- |
| `OK` | The socket is open, counted for the sender's app. |
| `BAD_MESSAGE` | The body does not decode, or the handle count is not 1. |
| `NO_MEMORY`, `BUSY` | The per-app or total socket limit is reached. |
| `ACCESS_DENIED` | Sent on a connection other than a plain one. |

On any refusal `netd` closes the handle.

### GetStatus

No body. Accepted on every connection, but not on a socket control channel, where it is
`UNSUPPORTED`. The reply `StatusReply` is a u8 count of 0 to 4, then one `Iface` per
interface: `lo` first, then `net0` once its driver has answered the handshake.

| `Iface` field | Type | Meaning |
| --- | --- | --- |
| `name` | `str8`, 1 to 15 bytes | `lo` or `net0` |
| `mac` | 6 bytes | `lo` shows the made-up `02:00:00:00:00:01`. |
| `up` | bool | Configured up and, for `net0`, link up. `lo` is always up. |
| `addr` | `Option<(Ipv4, u8 prefix)>` | `lo` is 127.0.0.1/8. `net0` shows none while down or unaddressed. |
| `gateway` | `Option<Ipv4>` | |
| `dns` | DNS list | Empty while down. `lo` has none. |
| `dhcp` | bool | The address came from a DHCP lease. |
| `lease_s` | u32 | Seconds left on the lease, or 0. |
| `rx_frames`, `tx_frames`, `rx_dropped` | u64 each | Always 0 for `lo` |
| `driver_restarts` | u32 | Times a driver connection brought `net0` up again after the first (NET7). Always 0 for `lo`. |

### Sockets

No body. Reply `SocketList`: a u16 count of 0 to 512, then rows. A plain connection lists
its own app's sockets. The admin connection lists every app's. A grant gets
`ACCESS_DENIED`.

| Row field | Type | Meaning |
| --- | --- | --- |
| `app` | u64 | The app that opened the socket |
| `kind` | u8 | As in `Socket` |
| `local` | Endpoint | The socket's own address and port |
| `peer` | `Option<Endpoint>` | The connected peer, if any |
| `state` | u8 | For TCP: 0 closed, 1 listen, 2 SYN-SENT, 3 SYN-RECEIVED, 4 established, 5 FIN-WAIT-1, 6 FIN-WAIT-2, 7 CLOSE-WAIT, 8 closing, 9 LAST-ACK, 10 TIME-WAIT. Other kinds show 0. Any value decodes. |

## Socket requests

These requests are served on a socket's control channel. Each socket request that does
not keep a handle must carry none. A request with stray handles is `INVALID`, and its
handles are closed.

### Connect

Body: endpoint (`addr`, `port`). The address must not be 0.0.0.0 or in 224.0.0.0/3, and
the port must not be 0. Otherwise the request is `INVALID`.

`TcpStream` carries exactly 2 handles from the client's one-way streams. The first is the
write end of the receive stream, which `netd` writes arriving bytes into. The second is
the read end of the send stream, which `netd` reads bytes to send from.

- Each handle must be its stream's end of a stream with only the one-way flag. The
  receive handle is end 0 with `WRITE` and `WAIT`. The send handle is end 1 with `READ`
  and `WAIT`.
- No other rights are allowed beyond `DUPLICATE` and `TRANSFER`.
- The two handles must belong to two different streams, neither already held by any
  socket.

`OK` comes at once. When the handshake ends, `netd` sends a `Connected` or `Error` event.
The handshake times out after 75 s. A connect with no route answers `OK`, then sends
`Error { Unreachable }`. Refusals: `INVALID` (not a fresh socket, wrong handles),
`NO_MEMORY` or `BUSY` (buffers), `BUSY` (no ephemeral port).

`Udp` carries no handle. It narrows the socket to that one peer. A UDP socket that is not
yet bound first binds 0.0.0.0 on an ephemeral port. Other socket kinds get `UNSUPPORTED`.

### Bind

Body: endpoint. Port 0 asks for an ephemeral port. The request carries no handle, or one
handle: a listen grant's client end. More than one handle is `INVALID`, and all are
closed. Whatever the answer, the reply returns the handle the `Bind` carried.

| Address | Allowed |
| --- | --- |
| 0.0.0.0 or an address of `net0` | Only with a listen grant for this protocol and port, made for this socket's app. A TCP bind to port 0 is always `ACCESS_DENIED`, since no grant names port 0. A UDP bind to port 0 needs no grant, and such a socket then takes datagrams only from peers it has sent to (at most 64). Otherwise `ACCESS_DENIED`. |
| Any other address in 127.0.0.0/8 | Free, any port, takes any sender |
| Any other address | `INVALID`, grant or not |

Only `TcpListener` and `Udp` bind. A socket that is not fresh gets `INVALID`, and so does
an echo socket. A `TcpStream` gets `UNSUPPORTED`. A port taken for the same protocol, on
the same address or where either side is 0.0.0.0, is `BUSY`. A UDP bind charges its
buffers, so it can also fail with `NO_MEMORY` or `BUSY`. A socket bound with a grant
keeps what the grant allowed for its whole life, even after the grant closes (NET4).

### Listen

Body: `backlog` u16, from 1 to 32. Only for a bound `TcpListener`, otherwise `INVALID`.
At least one listening socket must be paid for, or the request fails with `NO_MEMORY` or
`BUSY`. A 0.0.0.0 listener listens on both `lo` and `net0`.

### Accept

No body. Carries exactly 3 handles, all created by the client: the new socket's control
channel server end, then its receive and send stream ends, checked as for `Connect`.
Only for a listening socket, otherwise `INVALID`. The reply `Accepted` comes when a
connection arrives. It carries the peer's endpoint and no handle. The accepted socket
counts against the app's socket limit when the `Accept` is taken (`NO_MEMORY`, `BUSY`).
When 32 `Accept`s are already waiting, the request is `BUSY`.

### SendTo

Body: endpoint, then a `blob` payload of at most 65,507 bytes. Only for `Udp`, otherwise
`UNSUPPORTED`. The peer is checked as for `Connect`. The payload limit per interface is
16,384 bytes on `lo` and 1,472 on `net0`. Past it the request is `INVALID`. With no route
it is `UNAVAILABLE`, and with smoltcp's buffer full it is `BUSY`. An unbound socket first
binds 0.0.0.0 on an ephemeral port.

### Echo

Body: `addr` (`Ipv4`), `id` u16, `seq` u16, then a `blob` payload of at most 1,472 bytes.
Only for `Echo`, otherwise `UNSUPPORTED`. The address must not be 0.0.0.0 or in
224.0.0.0/3 (`INVALID`). With no route the request is `UNAVAILABLE`, and with the buffer
full it is `BUSY`. The ICMP identifier on the wire is chosen by `netd` and is unique per
echo socket. The client's `id` is a label that comes back in `EchoReply`. At most 64
requests wait per socket. `netd` answers no echo request itself at this revision. Ruling
R3 is scheduled to change that in milestone 4.

### LocalAddr and PeerAddr

No body. `LocalAddrReply` and `PeerAddrReply` each carry an endpoint. A fresh socket's
local address is 0.0.0.0:0, and an echo socket's local address is `INVALID`. `PeerAddr`
works for a TCP connection or a connected UDP socket. Otherwise it is `INVALID`.

### SetOption

Body: `option` u8, then `value` u32.

| Option | Code | Sockets | Allowed values |
| --- | --- | --- | --- |
| `NoDelay` | 1 | TCP | 0 or 1. 1 turns Nagle's algorithm off. |
| `KeepAliveS` | 2 | TCP | 0 (none) to 7200 seconds |
| `Ttl` | 3 | All | 1 to 255 |
| `RecvBuffer` | 4 | TCP | 4,096 to 262,144 bytes, only before connect or listen |
| `SendBuffer` | 5 | TCP | 4,096 to 262,144 bytes, only before connect or listen |

A TCP option on another kind is `UNSUPPORTED`. A value out of range, or a buffer size
set too late, is `INVALID`. An unknown option code is `BAD_MESSAGE`.

### Shutdown

Body: `how` u8: 1 is `SHUT_READ`, 2 is `SHUT_WRITE`, 3 is `SHUT_BOTH`. Any other value is
`BAD_MESSAGE`. Only for a TCP connection, otherwise `INVALID`. Reading stops at once. For
writing, the client closes its send stream's write end, and `netd` sends FIN once the
stream is drained.

## Events

Events carry `txid` 0 and are not answered.

| Event | Body | When |
| --- | --- | --- |
| `Received` | Endpoint, `blob` of at most 65,507 bytes | A UDP datagram arrived. If it does not fit now, it is dropped and counted. |
| `EchoReply` | `addr`, `id`, `seq`, `blob` of at most 1,472 bytes, `rtt_us` u32 | A reply to a waiting echo request |
| `Error` | `kind` u8: 1 `Reset`, 2 `Refused`, 3 `TimedOut`, 4 `Unreachable` | A TCP socket ended badly. Sent for TCP only. |
| `Connected` | None | A TCP connect completed. |

`netd` queues `Error` before it closes the socket's stream ends. A client that reads end
of input therefore always finds the event (spec §5.3, NET6). A clean end has no `Error`.
When a client closes a TCP socket's control channel, what it already wrote is still sent,
then FIN, for at most 30 s.

## Admin requests

### Grant

Body: an action tag u8, the action, then `app` u64.

| Tag | Action | Fields | Refused |
| --- | --- | --- | --- |
| 1 | `Listen` | `proto` u8 (1 TCP, 2 UDP), `port` u16 | Port 0 is `INVALID`. |
| 2 | `Configure` | `iface` `str8` (1 to 15 bytes) | A name that is not `net` followed by digits is `INVALID`. That includes `lo`. |

Accepted only on the admin connection. Elsewhere it is `ACCESS_DENIED`. On `OK` the reply
carries one handle: the grant channel's client end. The grant counts against `app` (at
most 16, `BUSY` past that) until the channel closes. A configure grant may name an
interface `netd` does not have. Its `Configure` is then `NOT_FOUND`. People get grants
through `privd`'s `net.listen <proto>:<port>` and `net.configure <iface>` actions.
Services get them through `net_listen` in their configuration (NET4).

### Configure

Body: `iface` `str8` (1 to 15 bytes), a setting tag u8, then the setting.

| Tag | Setting | Fields |
| --- | --- | --- |
| 1 | `Dhcp` | None |
| 2 | `Static` | `addr` `Ipv4`, `prefix` u8 (0 to 32), `gateway` `Option<Ipv4>`, `dns` DNS list |
| 3 | `Up` | None |
| 4 | `Down` | None |

Accepted on the admin connection and on a configure grant for the same interface.
Elsewhere it is `ACCESS_DENIED`.

| Status | Cause |
| --- | --- |
| `OK` | Applied and saved to `/etc/net.conf`, or nothing to change |
| `INVALID` | `iface` is `lo`, or a `Static` address, gateway or DNS server breaks the [address rules](net-conf.md#address-rules) |
| `NOT_FOUND` | Any interface other than `net0` and `lo` |
| `UNAVAILABLE` | `/etc/net.conf` could not be saved. Nothing changed. |
| `BAD_MESSAGE` | The body does not decode. |

`Dhcp` drops servers set on the line (`dhcp dns …`) and keeps a written fallback. From
`static`, it moves to plain DHCP. When `net0` already uses DHCP with no servers on the
line, `Dhcp` changes nothing. What is written, and when, is in
[/etc/net.conf](net-conf.md#write-back). If `netd` started without a network device, it
answers `Configure { net0, Up }` with `OK` and then exits with code 7 to be started
again. Rulings R2 (`net save`) and R5 (`Renew`) are scheduled to add requests in
milestone 4.

## Evidence

The codec's round trips, bounds and ordinal block are host-tested in
`crates/sumi-proto/src/tests.rs` (`net_round_trips`, `net_bounds_are_enforced`,
`net_ordinals_are_unique`). The `netd` decisions are tested in
`user-std/netd/src/tests.rs` and in the test module of `user-std/netd/src/sockets.rs`.
Invariants NET4, NET5 and NET6 state the guarantees and list their tests.
