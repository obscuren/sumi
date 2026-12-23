---
title: Use the network with std::net
description: Connect, listen, send datagrams and look up names with Rust's standard library on Sumi, and handle each error.
audience: developers
subsystem: networking
topic: std-net
status: current
verified_at: "dcb303850e0ceb26527cdc66b9166746eb3bd8b7"
order: 5
sources:
  - third_party/rust-std-sumi/SUMI.md
  - third_party/rust-std-sumi/files/std/src/sys/pal/sumi/net.rs
  - third_party/rust-std-sumi/files/std/src/sys/pal/sumi/startup.rs
  - third_party/rust-std-sumi/files/std/src/os/sumi/net.rs
  - third_party/rust-std-sumi/files/std/src/os/sumi/startup.rs
  - third_party/rust-std-sumi/patches/0001-sumi-target.patch
  - crates/sumi-net/src/error.rs
  - crates/sumi-net/src/socket.rs
  - crates/sumi-net/src/control.rs
  - crates/sumi-net/src/tests.rs
  - crates/sumi-net/src/tests/threads.rs
  - crates/sumi-proto/src/net.rs
  - user-std/netd/src/access.rs
  - user-std/netd/src/limits.rs
  - user-std/netd/src/sockets.rs
  - user-std/netd/src/tcp.rs
  - user-std/netd/src/udp.rs
  - user-std/dnsd/src/limits.rs
  - user-std/dnsd/src/cache.rs
  - crates/sumi-proto/src/dns.rs
  - user-std/stdnet/src/main.rs
  - user-std/tools/src/bin/nc.rs
  - user-std/tools/src/bin/fetch.rs
  - user-std/tools/src/http.rs
  - user-std/sumi-tls/src/
  - user-std/sumi-tls/Cargo.toml
  - crates/sumi-config/src/session_view.rs
  - user-std/appd/src/terminal.rs
  - user/testconf/login-system.conf
  - xtask/src/user.rs
---

# Use the network with std::net

You have a Rust program that opens TCP connections, serves them, sends UDP
datagrams or looks up names. On Sumi it uses `std::net`, as it does
elsewhere. Most code needs no change. This page shows what is different: who
may listen, which calls are not there, and what each error means.

Behind `std::net` is the network service, `netd`, at `/svc/net`. The name
service, `dnsd`, at `/svc/dns` looks up names. Your program opens both paths
through its *view*, the part of the file hierarchy it can see.

## Requirements

- A program built for Sumi with this repository's Rust toolchain. Programs in
  `user-std` are built that way, and so are projects made with
  `cargo sumi new`. No extra dependency is needed.
- A view that keeps `/svc/net`, and `/svc/dns` for names. Console sessions and
  desktop terminals keep both, so a program started there has the network,
  unless it was started with Fude's `only` and without `net`. Apps opened from
  the desktop have neither. A service lists them in its `ns` line, for example
  `ns = /boot /svc/net /svc/dns`.
- Nothing more to connect out, send UDP, or listen on 127.0.0.1. To listen
  where other machines can reach you, your program needs a
  [listen grant](#listen-where-other-machines-can-reach-you).

## Example: a small server

This server sends each client's first line back. It listens on 127.0.0.1:8080,
or on the address you give it.

```rust
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::ExitCode;
use std::thread;
use std::time::Duration;

/// Sends the client's first line back.
fn answer(mut stream: TcpStream) -> io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(30)))?;
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;
    let mut line = String::new();
    BufReader::new((&stream).take(1024)).read_line(&mut line)?;
    stream.write_all(line.as_bytes())
}

fn serve(at: &str) -> io::Result<()> {
    let listener = TcpListener::bind(at)?;
    println!("lined: listening on {}", listener.local_addr()?);
    loop {
        match listener.accept() {
            Ok((stream, peer)) => {
                // `thread::spawn` would end the program if there is no room for a thread.
                let started = thread::Builder::new().spawn(move || {
                    if let Err(e) = answer(stream) {
                        eprintln!("lined: {peer}: {e}");
                    }
                });
                if let Err(e) = started {
                    eprintln!("lined: {peer}: no thread: {e}");
                }
            }
            // The network service has ended, and this listener with it.
            Err(e) if e.kind() == ErrorKind::NetworkDown => return Err(e),
            // Such as no room for another connection. Give the others time to end.
            Err(e) => {
                eprintln!("lined: accept: {e}");
                thread::sleep(Duration::from_millis(200));
            }
        }
    }
}

fn main() -> ExitCode {
    let at = std::env::args().nth(1);
    match serve(at.as_deref().unwrap_or("127.0.0.1:8080")) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("lined: {e}");
            ExitCode::FAILURE
        }
    }
}
```

Run `lined` in one terminal. In another, send it a line.

```sh
echo hello | nc 127.0.0.1 8080
```

`nc` prints `hello`. Now run `lined 0.0.0.0:8080` in the terminal. That
address is open to other machines, and you have no grant for it, so the
program ends with this message:

```text
lined: listening beyond this machine needs a listen grant for the port
```

The same program, unchanged, listens there as a service with
`net_listen = tcp:8080`.

To put the program into a Sumi image, make it a package in `user-std`, add it
to `members` in `user-std/Cargo.toml`, and give it a `Program` entry in
`xtask/src/user.rs`. `user-std/stdnet` is a small package to copy from.

## What works

- **`TcpStream`, `TcpListener` and `UdpSocket`**, with their addresses,
  `shutdown`, `peek` and `peek_from`, `take_error`, `nodelay` and `ttl`.
- **Several threads on one socket**, by reference or with `try_clone`. One
  thread may read while another writes. `shutdown` in one thread ends a `read`
  or `write` that waits in another. A clone is the same socket, so it shares
  the timeouts and the non-blocking setting.
- **`write_vectored` on a `TcpStream`** sends all the buffers of one call, in
  order, until one goes out only in part. It returns how many bytes went out. If
  an error or a timeout comes after some bytes, you get the count, and the next
  write meets the error. What another thread writes to the same connection may
  land between two buffers.
- **Names**, through `ToSocketAddrs`. `TcpStream::connect("build.lan:80")`
  asks `dnsd` and tries each address in turn.
- **Closing.** Dropping the last clone closes the socket. `netd` still sends
  what you wrote to a connection, for at most 30 seconds. If the other side
  dropped its socket, your writes may go on without an error for as long.

An accepted connection has its listener's `ttl`. Set that before the first
`accept`: a connection that an earlier `accept` waited for can keep the old
value. An accepted connection blocks, even if the listener does not.

## What does not work

| You want | On Sumi |
| --- | --- |
| IPv6 | Every call with an IPv6 address is `Unsupported`. A list of addresses goes on to its next one. A name gives IPv4 addresses only. |
| Multicast | Joining a group is `Unsupported`. Sending to a group's address is `InvalidInput`. |
| Broadcast | `set_broadcast(true)` is `Unsupported`. Sending to 255.255.255.255 is `InvalidInput`. |
| Linger | `set_linger(Some(_))` is `Unsupported`, and `linger()` is always `None`. |
| Async runtimes such as `mio` and `tokio` | They do not know Sumi, and no call waits for many sockets at once. Use a thread for each connection, or non-blocking calls with a pause between them. |
| TLS in `std::net` itself | Use the `sumi-tls` library: [Connect over TLS](#connect-over-tls). |
| TLS in C programs | There is no library for it yet. |
| Sockets in C programs | There are none yet. |
| `ping`, or reading the network settings | `std::net` has no call for these. Programs in this repository use the [`sumi-net` crate](sockets.md). |
| All buffers in one `read_vectored`, or in one `write_vectored` on anything but a `TcpStream` | `read_vectored` fills only the first buffer that is not empty, on a `TcpStream` too. For pipes, files, standard output and standard error, `write_vectored` writes only the first one. `std` allows both, so use the count that comes back. |

**You cannot connect to 0.0.0.0.** It is `InvalidInput`. Some other systems
take that address as "this machine". A listener bound to 0.0.0.0 gives
0.0.0.0 as its `local_addr()`, so connect to 127.0.0.1 and the listener's port
instead.

## Timeouts and non-blocking calls

| Setting | What it limits | When it runs out |
| --- | --- | --- |
| `set_read_timeout` | `read`, `peek`, `recv`, `recv_from`, `peek_from` | `TimedOut` |
| `set_write_timeout` | A TCP `write`, a whole `write_vectored`, and a UDP send that waits for room | `TimedOut` |
| `TcpStream::connect_timeout` | The whole connect to one address | `TimedOut` |
| `set_nonblocking(true)` | Every read, write and send above, and `accept`. Not `connect`. | `WouldBlock` |

- **Test for `TimedOut`, not only `WouldBlock`.** On Unix a read timeout
  usually gives `WouldBlock`. On Sumi it is always `TimedOut`.
- A timeout of zero is `InvalidInput`. Use `None` for no timeout.
- `TcpStream::connect` without a timeout waits until `netd` gives up, after
  75 seconds for each address.
- Looking up a name takes at most 12 seconds. No setting changes that.
- Requests that `netd` answers at once, such as `bind`, `local_addr` and
  `set_nodelay`, wait for that answer whatever you set.
- A non-blocking `accept` loses no connection. If one arrives between two
  calls, the next call returns it.

## UDP

- `Ok` from `send` or `send_to` means that `netd` took the datagram. It does
  not mean that it arrived.
- **No error comes back if nobody receives a datagram.** On Linux, `recv` can
  then give `ConnectionRefused`. On Sumi it goes on waiting, so set a read
  timeout.
- A socket bound to 0.0.0.0 keeps 0.0.0.0 as its `local_addr()` after
  `connect`. On Unix that shows the machine's own address, and some programs
  look it up that way. It does not work here.
- A datagram to another machine holds at most 1,472 bytes, and one on this
  machine 16,384. A longer one is `InvalidInput`.
- `netd` holds 16 KiB or 32 datagrams for each socket until they are sent. When
  that is full, a send waits for room.
- A socket keeps at most 256 datagrams, or 256 KiB, that you have not read.
  Later ones are lost.
- A socket bound to 0.0.0.0 with port 0 needs no grant. It receives only from
  addresses it has sent to.
- `send`, `recv` and `peek` need a `connect` first. Without one they are
  `NotConnected`.

## Connect over TLS

For `https` and other secure connections, use the `sumi-tls` library with
[`rustls`](https://docs.rs/rustls/0.23.43/rustls/). `sumi-tls` decides whom to trust. It
reads the system's authorities and what administrators added and blocked, and
gives you `rustls`'s own `ClientConfig`. So a Rust library that takes a
`ClientConfig` works with it too. The TLS runs over an ordinary `TcpStream`.

**What the program needs:**

- **The two crates.** A package in `user-std` adds these lines:

  ```toml
  [dependencies]
  sumi-tls = { path = "../sumi-tls" }
  rustls = { version = "0.23.43", default-features = false, features = ["std"] }
  ```

  A package in a workspace of its own needs its own path to `sumi-tls`, and also a
  `[patch.crates-io]` section with the path to this repository's
  `third_party/ring`. The `ring` from the registry does not build for Sumi.
- **The files in its view.** Terminals, console sessions and Fude's `only net`
  have them. A service lists all of `/etc` and `/sys` beside the network, for example
  `ns = /boot /sys /etc /svc/net /svc/dns`. `init` does not accept `/etc/certs`
  alone, because it lies inside a folder that another service serves.
- **A date.** On a machine without a working clock there is no TLS. A service that
  starts with the system can also ask too early. It first calls
  `sumi_rt::wall_clock_wait(deadline)`, from the crate
  [`sumi-rt`](../../../user/sumi-rt/src/lib.rs), for example with
  `sumi_rt::deadline_after(ns)` as the deadline. A program that uses `std` takes the
  crate with `features = ["std"]`. `None` means that there is no date: the system
  has none, or it did not come in time.

This program prints a server's answer to a request for its first page.

```rust
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, StreamOwned};

/// The server's whole answer, headers included, to a request for its first page.
fn first_page(config: Arc<ClientConfig>, host: &str) -> io::Result<Vec<u8>> {
    let name = ServerName::try_from(host.to_owned()).map_err(io::Error::other)?;
    let tls = ClientConnection::new(config, name).map_err(io::Error::other)?;
    let tcp = TcpStream::connect((host, 443))?;
    tcp.set_read_timeout(Some(Duration::from_secs(30)))?;
    tcp.set_write_timeout(Some(Duration::from_secs(30)))?;
    let mut server = StreamOwned::new(tls, tcp);
    let request = format!("GET / HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    server.write_all(request.as_bytes())?;
    server.flush()?;
    let mut answer = Vec::new();
    server.read_to_end(&mut answer)?;
    Ok(answer)
}

fn main() -> ExitCode {
    let host = std::env::args().nth(1).unwrap_or("example.com".into());
    // Once for the whole program: every connection can share it.
    let config = match sumi_tls::client_config() {
        Ok(config) => config,
        Err(e) => {
            eprintln!("firstpage: {e}");
            return ExitCode::FAILURE;
        }
    };
    match first_page(config, &host) {
        Ok(answer) => {
            println!("{}", String::from_utf8_lossy(&answer));
            ExitCode::SUCCESS
        }
        Err(e) => {
            let why = sumi_tls::explain(&e).unwrap_or_else(|| e.to_string());
            eprintln!("firstpage: {host}: {why}");
            ExitCode::FAILURE
        }
    }
}
```

**`client_config()`** reads the files, or gives an `Error` that says which file is
at fault, or that there is no date. Print it and make no connection. Call it once
and share the result between connections and threads. It does not notice later
changes to the files. A service that runs for long follows a new block only after
a restart, or if it calls `client_config` again.

**`client_config_with(path)`** trusts only the authorities in one PEM file, for a
server of your own. What an administrator blocked stays blocked.

**`explain(&error)`** turns a failure of TLS into a sentence without the server's
name, such as `the certificate expired on Fri 11 Dec 2026`. It gives `None` if the
failure is not TLS's, for example a refused connection or a timeout: then use the
error's own text, as above. The end of the connection during the handshake is also
`None`.

Some things to know.

- **There is no way to skip the check.** Use `client_config_with` for a test
  server.
- `rustls` does the handshake with the first `read` or `write`, so a bad certificate
  shows up there. `write` can hold an error back until the next call. The `flush`
  in the example brings it out before the program waits for an answer.
- **`UnexpectedEof` from `read` means that the end was not announced.** The server, or
  somebody on the way, cut the connection. What came may be only a part. It is
  harmless only if the protocol itself says where the answer ends, and all of it
  came. In HTTP that is a `Content-Length`, or the last chunk. `fetch` stops
  reading there, so it takes such a page as whole.
- If your program refuses the server's certificate, `rustls` tells the server why, in
  a TLS alert such as `UnknownCA`. The server's log may show it.
- The timeouts of the `TcpStream` hold for the handshake too.
- TLS 1.3 and 1.2 are offered, and nothing older. There are no client
  certificates and no check for revoked ones. `sumi-tls` is only for connections
  that a program makes, not for a server.

[`fetch`](../../../user-std/tools/src/http.rs) uses the library this way (`secure`).
The messages are in [Network commands](../../reference/networking/network-commands.md#fetch).
How administrators change the files is in
[Decide whom programs trust for https](../../administration/networking/trusted-authorities.md).

## Listen where other machines can reach you

A bind to 127.0.0.1 is free. A bind to 0.0.0.0 or to the machine's own address
needs a listen grant for that protocol and port. Without one it is
`PermissionDenied`. A TCP bind to port 0 there always fails, because no grant
can name port 0.
[Decide who may listen on the network](../../administration/networking/listen-grants.md)
explains who gives grants.

**As a service**, name the ports in the service's configuration:

```text
[service lined]
parent = init
program = /boot/bin/lined
args = 0.0.0.0:8080
ns = /boot /svc/net
net_listen = tcp:8080
```

Your program does nothing special. A plain `bind` that is refused tries the
grants the program was started with, and finds the one for its port. The
grant stays available for a later `bind`.

**With a grant you hold yourself**, use `bind_with_grant`. It is an unstable
Sumi extension, so the crate needs `#![feature(sumi_ext)]`.

```rust
use std::net::TcpListener;
use std::os::sumi::net::TcpListenerExt;
use std::os::sumi::startup;

fn listen() -> std::io::Result<TcpListener> {
    // A service's own grant. After this, a plain `bind` no longer finds it.
    let mut grant = startup::take("net_listen");
    TcpListener::bind_with_grant("0.0.0.0:8080", &mut grant)
}
```

`bind_with_grant` shows `netd` this grant and no other. Afterwards the grant is
back in `grant`, whether the bind worked or not. It is `None` only if `netd`
ended before it answered, or if your program had no room for the answer in
about 10 seconds of trying. If you gave several addresses, a `bind` that lost a
grant tries no further one and returns that error. `UdpSocket` has the same
call, in `UdpSocketExt`.
The `nc` command uses both, with a grant that the person allows in the admin
box: see `user-std/tools/src/bin/nc.rs`.

### When netd ends

If `netd` ends, your listener is gone and so are your grants. `init` starts
`netd` again, but nothing gives a running program new grants. `accept` then
returns `NetworkDown`, every time.

> **A service must exit with a nonzero code on `NetworkDown`** (ruling R6).
> `init` then starts it again with fresh grants, unless its configuration says
> `restart = never`.

Take care with `for stream in listener.incoming()`. The loop never ends by
itself. If it skips errors, it spins once `netd` is gone. The example above
shows the right test.

A UDP socket is `NetworkDown` for good in the same way. A TCP connection is
`ConnectionReset`. A client opens a new socket and goes on.

## Errors, and what to do

Match on `io::Error::kind()`. The text of the error says the same in words.

| Kind | When | What to do |
| --- | --- | --- |
| `NetworkDown` | Opening a socket: `/svc/net` is not in your view | Add it to the service's `ns` line, or start the program from a terminal. Under `only`, use `only net`. Trying again cannot help. |
| `NetworkDown` | Opening a socket: `netd` is not running, is still starting, or has no room now | Try again after a pause |
| `NetworkDown` | `accept`, or a call on a UDP socket: `netd` has ended | [Exit](#when-netd-ends) if you are a service. Otherwise open a new socket. |
| `PermissionDenied` | `bind` outside loopback with no grant for the port | Bind to 127.0.0.1, or [get a grant](#listen-where-other-machines-can-reach-you) |
| `AddrInUse` | `bind`: the port is taken, or `netd` has no room for another socket | Choose another port, or try later |
| `AddrNotAvailable` | `bind`: not an address of this machine | Fix the address |
| `ConnectionRefused` | Nothing listens at that address and port | Check both |
| `HostUnreachable` | There is no way to the address: the network card is down, has no address, or has no gateway | Look at what `net` shows |
| `HostUnreachable` | Looking up a name: no name service, or it knows no server | The same. Early after the start, try again. |
| `TimedOut` | Your timeout ran out, `netd` gave up connecting after 75 seconds, or no name server answered | Try again, or allow more time |
| `WouldBlock` | A non-blocking call would have to wait | Call again later |
| `ConnectionReset` | The other side ended the connection abruptly, or `netd` ended | Open a new connection |
| `BrokenPipe` | You write after either side has ended this direction | Stop writing |
| `NotConnected` | UDP `send`, `recv`, `peek` or `peer_addr` without `connect` | Call `connect`, or use `send_to` and `recv_from` |
| `NotConnected` | TCP `peer_addr`, `local_addr` or `shutdown` after the connection ended with an error | Ask for the addresses while it stands |
| `NotFound` | The name has no IPv4 address | Report it. `dnsd` gives the same answer for 30 seconds. |
| `InvalidInput` | Connecting or sending to 0.0.0.0, to port 0, to a multicast address or to 255.255.255.255, sending to another machine from a UDP socket on 127.0.0.1, a datagram that is too long, a timeout of zero, a `ttl` of 0 or above 255, or a name that is not a legal host name | Fix the value |
| `OutOfMemory` | You are at your [limit](#limits) of sockets or buffers, or your program is out of memory | Close sockets you do not need |
| `ResourceBusy` | `netd` has no room for this now, or too many names are being looked up | Try again after a pause |
| `Unsupported` | See [What does not work](#what-does-not-work) | Do without |
| `Other` | The network service failed in a way that has no kind of its own | Report it |

A TCP connection that ended with an error gives that error on every later
`read` and `write`. `take_error` gives it once.

## Limits

An *app* here is one service, or everything in one login session. All its
programs share these limits.

| Limit | Value | Past it |
| --- | --- | --- |
| Open sockets for each app | 64 | `OutOfMemory` |
| `netd`'s buffers for each app | 4 MiB | `OutOfMemory` |
| Connections that wait for `accept` | 32 | A further client must try again |
| Names being looked up for each app | 8 | `ResourceBusy` |

- **What counts as a socket.** A listener, each connection, and each `accept`
  that waits. After a non-blocking `accept` that found nothing, one stays
  counted until a connection uses it or the listener is dropped. A connection
  you dropped counts until both sides have ended it, for at most 30 seconds.
- **What takes buffers.** A TCP connection takes 64 KiB. A listener takes
  128 KiB on 127.0.0.1 and 256 KiB on any other address. A UDP socket takes
  36 KiB on 127.0.0.1 and 72 KiB on 0.0.0.0.
- **The backlog.** You cannot choose it in `std::net`. `std` asks for 128, and
  32 is the most there is.

`netd` also has [limits for all apps together](../../reference/networking/net-service-protocol.md#limits).

## Evidence and limits of this page

**On the host.** The kinds in the table are checked by
`each_error_has_its_kind` in `crates/sumi-net/src/error.rs`. The sharing of one
socket by several threads is checked in `crates/sumi-net/src/tests/threads.rs`,
among others by `shutdown_from_another_thread`,
`polling_accepts_every_connection`, `netd_gone_ends_accept_and_recv` and
`take_error_once`. `write_vectored` is checked in `crates/sumi-net/src/tests.rs`,
in the four tests whose names start with `a_vectored_write_`. The binding rule is checked by
`bind_needs_a_grant_outside_loopback` in `user-std/netd/src/tests.rs`. See NET4
in the [invariants](../../invariants.md#18-network-phase-11). How `std` is built
for Sumi is [T2](../../invariants.md#14-third-party-code) there.

**Not covered on the host.** `std`'s own part has no host tests. That includes
the search for a grant, the timeouts and the wait for room in a UDP send.

**In a guest.** `user-std/stdnet` checks this page's behavior in the login
boot: [the guest network checks](../../engineering/networking/guest-network-checks.md)
list its cases. All but `write_vectored`, which is newer, held on 22 December 2026,
on x86 and aarch64, with the code of commit `4ad9f760`. On 23 December 2026 all of
them, `write_vectored` included, held in a `fude-net` boot on aarch64. No check
ends `netd` under a program that uses `std::net`. None makes a `bind` lose its
grant, or `netd` run out of room at the moment a program starts to listen.

**The examples** on this page were compiled for x86 and aarch64. They have not
run on Sumi.

**TLS** ran in the login and `fude-net` boots of 23 December 2026, on x86 and
aarch64: `fetch` used the library against a test server on 127.0.0.1. No real
website was contacted. On the host, `user-std/sumi-tls/src/tests/` checks the
library against servers on the same machine (NET12 and NET13). The function `first_page` of the example ran on a Mac
against a test server, with another configuration, because a Mac has no
`/etc/certs`.

**Further reading:**
[Sockets with the internal sumi-net crate](sockets.md),
[Resolving names](resolving-names.md) and
[Network commands](../../reference/networking/network-commands.md), whose `nc`
and `fetch` are built on `std::net`.
