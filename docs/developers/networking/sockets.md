---
title: Sockets with the internal sumi-net crate
description: Use the network from code in this repository that std::net does not serve, and handle each error.
audience: developers
subsystem: networking
topic: sockets
status: current
verified_at: "176f97e5d36fa6fa13f7e9de0549053630f63bf9"
order: 10
sources:
  - crates/sumi-net/src/lib.rs
  - crates/sumi-net/src/socket.rs
  - crates/sumi-net/src/control.rs
  - crates/sumi-net/src/lock.rs
  - crates/sumi-net/src/error.rs
  - crates/sumi-net/src/tests.rs
  - crates/sumi-net/src/tests/threads.rs
  - crates/sumi-net/Cargo.toml
  - crates/sumi-proto/src/net.rs
  - user-std/netd/src/access.rs
  - user-std/netd/src/limits.rs
  - user-std/netd/src/tcp.rs
  - user-std/netd/src/sockets.rs
  - user/testprogs/src/bin/netcheck.rs
  - user/testprogs/src/bin/dnsfake.rs
  - user/testprogs/Cargo.toml
  - user-std/dnsd/src/program.rs
  - user/sumi-rt/src/privilege.rs
  - crates/sumi-config/src/session_view.rs
  - user-std/appd/src/terminal.rs
  - user-std/tools/src/ping.rs
  - user-std/stdnet/src/main.rs
  - user/testconf/login-system.conf
  - xtask/src/user.rs
---

# Sockets with the internal sumi-net crate

> **Start with `std::net`.** Most programs should use Rust's standard library:
> see [Use the network with std::net](std-net.md). `sumi-net` is an **internal
> client crate**, not a supported SDK. Its interface may change without notice.

You are writing code in this repository that needs something `std::net` cannot
do. On Sumi every socket is served by the network service, `netd`, at
`/svc/net`, and `sumi-net` is the client of that service. `std::net` is built on
it. This page shows how to open, connect and listen, how to listen where other
machines can reach you, and what each error means.

Use `sumi-net` for:

- **Echo requests**, as `ping` sends them.
- **The network's state and settings**: the status, the lists of sockets and
  grants, and changes to the settings. `net` and `ifconfig` use these.
- **A deadline on every call, or a port loop** that waits on many sockets at
  once. `dnsd` works this way.
- **Buffer sizes**, through `RecvBuffer` and `SendBuffer`.
- **`no_std` programs**, such as those in `user/testprogs`.

## Requirements

- A program built in this repository for the Sumi target, with `sumi-net`
  and `sumi-rt` as path dependencies, and `sumi-proto` for the shutdown
  constants. `user/testprogs` has all three. A `std` program such as `dnsd`
  in `user-std` can use the crate the same way.
- A view that keeps `/svc/net`. Console sessions keep it, and so do desktop
  terminals (ruling R8). A program started there has the network, unless it
  was started with Fude's `only` and without `net`. Apps opened from the
  desktop, or with `open`, do not have it. A service lists it in its `ns` line,
  for example `ns = /boot /svc/net`.
- Nothing more to connect out, send UDP or listen on loopback. Listening
  where other machines can reach you needs a listen grant, described below.

## The model

- **`Net`** is one connection to `/svc/net`. `Net::open(Sys, view,
  deadline)` opens it through your view, the `ns` handle your program was
  started with. Every socket is opened through a `Net`.
- **`TcpStream`**, **`TcpListener`**, **`UdpSocket`** and **`Echo`** (ping)
  are the sockets. Each has its own channel to `netd`, so closing the `Net`
  does not end them.
- **Deadlines are absolute** times on the monotonic clock (time since boot,
  not the date), as returned by `sumi_rt::deadline_after(ns)`. Every call that can wait takes one. A
  deadline of 0 polls once, and `WAIT_FOREVER` never runs out. A wait that
  runs out is `NetError::Deadline`.
- **Addresses** are IPv4 only, as `[u8; 4]`, with the port as a separate
  `u16`. To turn a name into an address, see
  [Resolving names](resolving-names.md).
- **Threads share a socket by reference.** Every socket call takes `&self`.
  One thread may wait for bytes, a datagram or a connection while others
  send, ask for an address or shut down, and each call keeps its own
  deadline. `shutdown(SHUT_WRITE, …)` ends a `write` that waits in another
  thread with `NetError::Closed`.
- **A `Net` is for one thread at a time.** It can move between threads but
  cannot be shared. A program with several threads opens one `Net` per
  thread, or puts it behind a lock.

Your program pays for each socket's kernel objects, its channel and, for
TCP, two one-way streams. A program that never reads its data fills only
its own memory, never `netd`'s.

## Example: a TCP exchange over loopback

This program listens on loopback, connects to itself, sends five bytes and
reads them on the other side. It needs no grant. It follows the loopback
step of `user/testprogs/src/bin/netcheck.rs`, which runs in the login test
boot.

```rust
#![no_std]
#![no_main]

use sumi_net::{Handle, Net, NetError, Sys, TcpListener, TcpStream};
use sumi_proto::net::SHUT_WRITE;
use sumi_rt::{bootstrap, deadline_after, debug_format};

const SECOND: u64 = 1_000_000_000;
const LOOPBACK: [u8; 4] = [127, 0, 0, 1];

fn exchange(view: Handle) -> Result<usize, NetError> {
    let net = Net::open(Sys, view, deadline_after(10 * SECOND))
        .map_err(NetError::from_status)?;
    // Loopback needs no grant, so the grant slot stays empty.
    let mut no_grant = None;
    let listener = TcpListener::bind(&net, LOOPBACK, 0, &mut no_grant, deadline_after(SECOND))?;
    listener.listen(1, deadline_after(SECOND))?;
    let (_, port) = listener.local_addr(deadline_after(SECOND))?;

    let client = TcpStream::connect(&net, LOOPBACK, port, deadline_after(5 * SECOND))?;
    let (server, _peer) = listener.accept(deadline_after(5 * SECOND))?;

    let end = deadline_after(5 * SECOND);
    let msg = b"hello";
    let mut sent = 0;
    while sent < msg.len() {
        sent += client.write(&msg[sent..], end)?;
    }
    client.shutdown(SHUT_WRITE, end)?;

    let mut buf = [0u8; 64];
    let mut got = 0;
    loop {
        match server.read(&mut buf[got..], end)? {
            0 => return Ok(got),
            n => got += n,
        }
    }
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let Some(log) = boot.take("debug_log") else {
        return 2;
    };
    let Some(view) = boot.take("ns") else {
        return 2;
    };
    match exchange(view) {
        Ok(n) => {
            let _ = debug_format(log, format_args!("sockdemo: {n} bytes over loopback"));
            0
        }
        Err(e) => {
            let _ = debug_format(log, format_args!("sockdemo: failed: {e:?}"));
            1
        }
    }
}
```

The expected line in the boot log is `sockdemo: 5 bytes over loopback`.

Some details:

- Port 0 asks for a random free port. `local_addr` tells you which.
- `write` may write fewer bytes than given and returns how many, so loop.
- `write_vectored` writes several buffers in order, all by one deadline, until one
  is not written whole. An error after the first byte gives the count, and the next
  write meets the error.
- `read` returns `Ok(0)` at a clean end: the peer shut down its sending
  side, as `shutdown(SHUT_WRITE, …)` does here.
- `peek` is a `read` that leaves the bytes for the next one.
- `take_error` tells once, without waiting, why a connection ended with an
  error. `read` and `write` go on returning that error.
- Dropping a socket closes it.

To run it, add it as a `[[bin]]` in `user/testprogs/Cargo.toml` and give it
a `Program` entry in `xtask/src/user.rs` that places it in `/boot/bin`, as
`netcheck`'s does. Then give it a `[service]` section with
`ns = /boot /svc/net`, for example in `user/testconf/login-system.conf` for
the login boot.

## Connect to another machine

`TcpStream::connect(&net, addr, port, deadline)` connects to any address
`net0` can reach and returns once the handshake has finished. `netd` gives
up on a handshake after 75 seconds with `NetError::TimedOut`. A shorter
deadline of your own ends the wait sooner with `NetError::Deadline`. With no
route it fails at once with `NetError::Unreachable`. That is so when `net0` is
down or has no address, and for an address outside its network when it has no
gateway. A
connection to `net0`'s own address stays inside the machine. Once connected,
`netd` never times the connection out. Keep-alives are your choice, through
`KeepAliveS`.

A stream has `local_addr`, `peer_addr` and `set_option`. The options are in
`sumi_proto::net::Opt`: `NoDelay`, `KeepAliveS`, `Ttl`, `RecvBuffer` and
`SendBuffer`. A TCP socket's buffers are 32 KiB each way by default, and
can be set from 4 KiB to 256 KiB before the socket connects or listens.
A listener has `set_option` too, and `netd` gives its options to each
connection as it is accepted.

## Send and receive UDP

```rust
let sock = UdpSocket::bind(&net, [0, 0, 0, 0], 0, &mut None, deadline_after(SECOND))?;
sock.connect(server, 53, deadline_after(SECOND))?;
sock.send_to(server, 53, &query, deadline_after(SECOND))?;
let reply = sock.recv_from(deadline_after(2 * SECOND))?;
```

This is how `dnsd` sends each DNS query. A UDP socket on 0.0.0.0 with port
0 needs no grant, but it takes datagrams only from peers it has sent to.
`connect` narrows it further, to one peer. `recv_from` returns a
`Datagram` with `addr`, `port` and `bytes`. `peek_from` returns the same
datagram and leaves it for the next call.

`netd` sends no error for a datagram that nobody received, so give `recv_from` a
deadline. The message format would allow one. The client would then tell it once,
by the next `recv_from`, `peek_from` or `take_error`, and the socket would go on.
A TCP connection's error repeats on every `read` and `write`.

`ping`, in `user-std/tools/src/ping.rs`, is a larger client of this crate. Its
`Echo` socket sends and receives in the same way.

A UDP socket on loopback with a fixed port takes datagrams from any local
sender. The test program `user/testprogs/src/bin/dnsfake.rs` serves on
127.0.0.1:53 this way.

- A datagram carries at most 1,472 bytes on `net0` and 16,384 on loopback.
  `netd` never splits one. A longer one is `NetError::Invalid`.
- What you send waits in the socket's buffer until `netd` passes it on. The
  buffer holds 16 KiB or 32 datagrams, whichever is reached first. A full one is
  `NetError::Busy`. Wait and send again, or accept the loss.
- `Ok` from `send_to` does not say that anyone is there. What you send to a
  machine that does not answer is lost after 3 s, without an error, and other
  machines are not held up. An app that sends to many silent machines at a time
  loses more of its own datagrams, also those to machines that would answer.
  The [limits](../../reference/networking/net-service-protocol.md#machines-that-do-not-answer)
  are in the protocol's reference.
- A socket keeps at most 256 unread datagrams and 256 KiB of payload.
  Later ones are dropped, as UDP allows.
- In a port loop, wait on `UdpSocket::handle()` for readability. Call
  `recv_from` with a past deadline after every other call on the socket too,
  from any thread, because such a call can take a datagram into the inbox
  while it waits for its reply.

## Listen where other machines can reach you

A bind on 0.0.0.0 or on `net0`'s address needs a listen grant for exactly
that protocol and port. Without it the bind fails with
`NetError::AccessDenied`. A TCP bind there on port 0 is always refused, because no
grant can name port 0: bind a fixed port and get a grant for it. A refused bind is
never quietly narrowed to loopback.
Who may hold grants is decided by the administrator, as described in
[Decide who may listen on the network](../../administration/networking/listen-grants.md).

**A service** gets its grants from its configuration. With
`net_listen = tcp:8080` in its `[service]` section, `init` passes the grant
as the start handle `net_listen`. A second item arrives as `net_listen:1`,
and so on, in the order the key lists them.

**A program run by a person** asks `privd` for one, which shows the admin
box:

```rust
let asked: Result<Handle, Status> =
    sumi_rt::privilege::request(view, "net.listen", "tcp:8080", deadline_after(120 * SECOND));
```

The call waits while the person answers the box. It returns the grant
handle, or the refusal's status: `ACCESS_DENIED` when the policy refuses
or the password is wrong, `CANCELLED` when the person dismisses the box,
and `BAD_MESSAGE` for a malformed target such as `tcp:080`.

Pass the grant to `bind` in an `Option`:

```rust
let mut grant = boot.take("net_listen");
let listener = TcpListener::bind(&net, [0, 0, 0, 0], 8080, &mut grant, deadline_after(SECOND))?;
listener.listen(16, deadline_after(SECOND))?;
```

`netd` hands the grant back with its answer, whether the bind succeeded or
not, so `grant` holds it again afterwards and can be used for another bind.
`grant` is left empty only if the answer was never read: the deadline passed,
`netd` went away, or your program had no room for the answer (its memory or
its handle table was full) in about 10 seconds of trying. A grant works only
for sockets of the app it was made for. A listener keeps what its grant
allowed for as long as it lives.

`UdpSocket::bind` takes a grant the same way. A UDP socket bound with a
grant takes datagrams from any sender.

Several threads may call `accept` on one listener, and each connection goes to
one of them. A call that ends with `NetError::Deadline` loses nothing: the
listener keeps its request to `netd`, and the next `accept`, by any thread,
takes the connection. A deadline of 0 therefore polls. Each request kept this
way counts as one of your app's sockets until a connection uses it or the
listener is dropped. A listener has as many as threads have waited at once, 32
at most.

## When `netd` restarts

If `netd` ends, every socket is reset and every grant dies with it. The new
`netd` knows neither your listener nor your grant, and nothing gives a
running program new grants. Ruling R6 therefore requires a listening
service to **exit with a nonzero code** when its grant dies. `init`'s
restart policy, `on-crash` or `always`, then starts it again with fresh
grants.

Two signs tell you:

- `accept` returns `NetError::Reset` once `netd` is gone, and keeps doing
  so.
- `sumi_net::grant_gone(&Sys, grant)` returns `true` once the grant's other
  end has closed. It never waits. A service with a port loop also adds each
  grant handle to the port with `SIG_PEER_CLOSED`.

```rust
loop {
    if grant.is_some_and(|g| grant_gone(&Sys, g)) {
        return 1; // nonzero: init starts the service again
    }
    match listener.accept(deadline_after(SECOND)) {
        Ok((stream, peer)) => serve(stream, peer),
        Err(NetError::Deadline) => {}
        Err(_) => return 1, // Reset once netd is gone
    }
}
```

A client sees a restart as `NetError::Reset` on its next call. Open a new
`Net` and new sockets to carry on.

## Handle each error

`Net::open` returns a status rather than a `NetError`. `NOT_FOUND` means
your view does not keep `/svc/net`. `NetError::from_status` converts it.

- **`AccessDenied`**: a bind outside loopback without a grant for that
  protocol and port, or with another app's grant. Bind to 127.0.0.1, or
  get a grant.
- **`Invalid`**: a bind to an address that is not one of this machine's,
  or a malformed request. Fix the address. Retrying cannot help.
- **`Busy`**: the port is already bound, or `netd` is at its limit for all
  apps, 512 sockets or 24 MiB of buffers. A full UDP send buffer is `Busy`
  too. Choose another port, or retry later.
- **`NoMemory`**: your app already holds 64 sockets or 4 MiB of buffers.
  Close sockets you no longer need.
- **`Refused`**: the peer refused the connection, because nothing listens
  on that port.
- **`TimedOut`**: `netd` gave up on the handshake after 75 seconds. It never
  times out an established connection.
- **`Unreachable`**: no route to the address, because `net0` is down, has no
  address, or has no gateway for an address outside its network. `connect`,
  `send_to` and `Echo::send` report it at once. Check the address and what
  `net` shows.
- **`Reset`**: the peer reset the connection, or `netd` went away. Open new
  sockets. A listening service exits.
- **`Closed`**: you wrote after the far end, or your own side, shut down
  writing. Stop writing.
- **`Deadline`**: your own deadline passed first. Use a longer deadline,
  or retry.
- **`NotFound`**: `Net::open`'s `NOT_FOUND` after conversion, meaning your
  view does not keep `/svc/net`. Name lookups use it too, as described in
  [Resolving names](resolving-names.md).
- **`Declined(reason)`**: `netd` refused a settings request and said why.
  Only `ConfigureGrant::configure` and `save` return it. Show the reason.
- **`Other(status)`**: any other status. Log it.

`TimedOut` is `netd`'s verdict and `Deadline` is your own wait. They differ
so that you can tell a slow peer from a deadline you set too short.

## Evidence and limits of this page

The client's behavior is checked on the host in
`crates/sumi-net/src/tests.rs`, among others by
`connect_sends_two_one_way_ends`, `bytes_flow_both_ways`,
`a_vectored_write_sends_every_buffer`, `a_vectored_write_has_one_deadline`,
`refused_connect_is_refused_and_leaves_nothing_open`,
`statuses_map_to_errors`, `bind_hands_over_the_grant`,
`refused_bind_hands_the_grant_back`, `unanswered_bind_loses_the_grant`,
`netd_gone_is_reset`, `grant_gone_after_peer_closed` and
`accept_after_netd_gone_is_reset`. The use of one socket by several threads is
checked there with real threads over a simulated kernel, in
`crates/sumi-net/src/tests/threads.rs`, among others by
`a_blocked_receiver_does_not_hold_up_a_sender`,
`each_thread_gets_its_own_reply`, `shutdown_from_another_thread`,
`two_threads_accept_two_connections`, `accept_keeps_its_request`,
`peek_then_read` and `take_error_once`. In the login boots of 22 December
2026, on x86 and aarch64, `stdnet` used sockets from several threads through
`std::net` (commit `4ad9f760`). The binding rules are checked by
`bind_needs_a_grant_outside_loopback` in `user-std/netd/src/tests.rs`.

In the x86 login boot of 21 December 2026, `netcheck` exchanged bytes over
loopback, was refused a bind on 0.0.0.0 without a grant, and listened on
0.0.0.0:7070 with its `net_listen` grant. The boots of 22 December 2026 did the
same on x86 and on aarch64. See NET4 and NET6 in the
[invariants](../../invariants.md#18-network-phase-11). The examples on this
page were not themselves built or run, and no guest check has restarted
`netd` under a listening service.

**Further reading:** [Use the network with std::net](std-net.md),
[The `/svc/net` protocol](../../reference/networking/net-service-protocol.md),
[Resolving names](resolving-names.md) and
[Decide who may listen on the network](../../administration/networking/listen-grants.md).
