---
title: Network commands
description: Options, output, messages and exit codes of net, ifconfig, ping, host, nc and fetch.
audience: reference
subsystem: networking
topic: network-commands
status: current
verified_at: "461c0b692a72fb7d5ca3bdb659723908851fe00f"
order: 5
sources:
  - user-std/tools/src/specs.rs
  - user-std/tools/src/net/
  - user-std/tools/src/ping.rs
  - user-std/tools/src/host.rs
  - user-std/tools/src/nc.rs
  - user-std/tools/src/fetch.rs
  - user-std/tools/src/http.rs
  - user-std/tools/src/host_port.rs
  - user-std/tools/src/sockets.rs
  - user-std/tools/src/bin/net.rs
  - user-std/tools/src/bin/ifconfig.rs
  - user-std/tools/src/bin/ping.rs
  - user-std/tools/src/bin/host.rs
  - user-std/tools/src/bin/nc.rs
  - user-std/tools/src/bin/fetch.rs
  - user-std/tools/tests/ping.rs
  - user-std/tools/tests/host.rs
  - user-std/tools/tests/nc.rs
  - user-std/tools/tests/fetch.rs
  - user-std/sumi-tls/src/
  - fude/src/narrow.rs
  - third_party/mozilla-certs/SUMI.md
  - user-std/privd/src/lib.rs
  - user-std/privd/src/program.rs
  - user/conf/policy.conf
---

# Network commands

This page describes `net`, `ifconfig`, `ping`, `host`, `nc` and `fetch` at
revision `dcb30385` (phase 11, milestone 5), and `fetch` with `https` as of
phase 12 part B. They are in `/bin`. For what to
type when, see [Use the network](../../users/networking/network-tools.md).

| Command | Purpose | Modelled on |
| --- | --- | --- |
| [`net`](#net) | Show and change the network settings | Sumi's own |
| [`ifconfig`](#ifconfig) | The same for one interface | BSD |
| [`ping`](#ping) | Send echo requests | FreeBSD |
| [`host`](#host) | Look up a name's addresses | BIND |
| [`nc`](#nc) | Copy bytes over TCP or UDP | OpenBSD |
| [`fetch`](#fetch) | Download over HTTP or HTTPS | FreeBSD |

A command with a borrowed name has a subset of the original's options, with
the same meaning. It refuses any other option.

## Common rules

- **IPv4 only.** An address is four decimal parts from 0 to 255 with no
  leading zero. `010.0.2.15` is refused.
- **Help.** Every command takes `--help`, which prints its options and
  exits 0.
- **Bad command line.** The command prints `COMMAND: why`, its usage line and
  ``Try 'COMMAND --help' for more.`` on standard error. It has not asked for
  a password or changed anything.
- **No network service.** `net`, `ifconfig`, `ping`, `nc` and `fetch` talk to
  `netd` through `/svc/net`. The words differ:

| | `net`, `ifconfig`, `ping` | `nc`, `fetch` |
| --- | --- | --- |
| Their view lacks `/svc/net` | `no /svc/net here` | `this program has no network: /svc/net is not in its view` |
| `netd` is not running | `the network service is not running, or still starting` | `the network service is not running, is still starting, or has no room now` |
| It cannot be opened for another reason | `/svc/net: STATUS` | The reason, such as `Permission denied` |

  `fetch` with an `https` URL first reads whom to trust. Where the view lacks
  `/etc/certs` too, as under Fude's `only` without `net`, it says
  `cannot use /etc/certs/trusted: REASON` instead (with `--ca-cert`,
  `/etc/certs/blocked`).

- **No name service.** `host` talks only to `dnsd`, through `/svc/dns`, and
  prints neither of those two messages. Without `dnsd` it says
  `;; no servers could be reached`. `nc` and `fetch` look a name up before they
  connect, so with a name they then say
  `cannot resolve NAME: Host name lookup failure`.
- **Permission.** Looking, connecting out and listening on 127.0.0.0/8 need
  none. The rest asks `privd`, which shows the admin box:

| Command | `privd` action |
| --- | --- |
| `net dhcp`, `static`, `up`, `down`, `renew`, and `ifconfig`'s changes | `net.configure IFACE` |
| `net save` | `net.configure net0` |
| `net sockets -a` | `net.sockets` |
| `nc -l` on an address outside 127.0.0.0/8 | `net.listen tcp:PORT` or `udp:PORT` |

The shipped policy allows all three to the `admin` group with a password.
The client allows up to 300 seconds for the request. Once `privd` sends
the prompt, it waits up to 120 seconds for a reply. A text console
session remembers an approval for 5 minutes, for that target only.

## net

```text
net [-a] [COMMAND [ARG]...]
```

| Command | Effect |
| --- | --- |
| (none) | A summary of every interface, the ping setting and the settings file |
| `if` | List the interfaces |
| `route` | Show the default route, or `no default route`. A gateway from DHCP that `net0` cannot reach is not used and not shown. |
| `dns` | List the DNS servers, one per line, or `no DNS servers` |
| `sockets` | List the open sockets of your own app (login session) |
| `sockets -a` | List every program's sockets, each with its app number first |
| `grants` | List the listen grants of your own app, or `no listen grants` |
| `dhcp IFACE` | Take the settings from DHCP |
| `static IFACE ADDR/N [gateway G] [dns D...]` | Set a fixed address. `gateway` comes before `dns`. At most three servers. |
| `up IFACE`, `down IFACE` | Bring the interface up, or take it down. If there was no network card when `netd` started, `up net0` makes `netd` start again to look for one. |
| `renew IFACE` | Ask DHCP for a new lease now |
| `save` | Write the running settings to `/etc/net.conf` |

`-a`, `--all` goes with `sockets` only.

### Summary

```text
net0  up  52:54:00:12:34:56  10.0.2.15/24  dhcp, lease 86400 s
      gateway 10.0.2.2  dns 10.0.2.3
      rx 120  tx 98  dropped 0  driver restarts 0
lo    up  127.0.0.1/8
pings: answered
settings: same as /etc/net.conf
```

| Field | Values |
| --- | --- |
| State | `up`, or `down` when the interface was taken down or has no link |
| Address | `ADDR/N`, or `no address yet, waiting for DHCP` |
| Source | `dhcp, lease N s`, or `static`. A fallback address from `/etc/net.conf` also shows as `static`. |
| `pings` | `answered`, or `not answered` with `answer_ping = no` in [`/etc/net.conf`](net-conf.md) |

The `settings` line compares what runs with the file `netd` read or wrote
last.

| `settings:` | Meaning |
| --- | --- |
| `same as /etc/net.conf` | A restart keeps these settings |
| `changed since boot; net save keeps them` | A restart loses the changes |
| `no /etc/net.conf; defaults` | There was no file, and nothing was changed: `net0` uses DHCP |
| `/etc/net.conf was refused (line N); defaults` | `netd` ignored the whole file when it started |
| `/etc/net.conf could not be read; defaults` | The file exists but reading it failed when `netd` started |

The last two stay until `netd` starts again, which a restart of the machine
does. Changes such as `net static` work meanwhile, but the line goes on saying
`defaults`.

### Sockets and grants

A TCP row is `tcp  LOCAL  listen` or `tcp  LOCAL  PEER  STATE`, such as
`established`. A UDP row is `udp  LOCAL`, or `udp  LOCAL  PEER` once the socket
is connected, as that of `nc -u HOST PORT` is. An open `ping` is `icmp  echo`.
With nothing open, the command prints `no open sockets`.

`net grants` rows are `tcp PORT` or `udp PORT`. `nc -l` gives its grant back
as soon as it listens, so its port shows under `net sockets` and not here.

### Changes

A change acts on the running system only. `net` then prints the interface
and the `settings` line, waiting a few seconds for a link or a lease. A
change is lost when the machine or `netd` restarts, unless `net save`
wrote it down.

- **`dhcp`** drops DNS servers that were set by hand, with `static` or with
  `dhcp dns` in the file. No command can set servers beside DHCP. On an
  interface already on plain DHCP it changes nothing. Use `renew` for a new
  lease.
- **`static`** refuses a gateway that is not another machine on the
  address's network, before it asks for a password. Without `gateway`, only
  that network can be reached.
- **`save`** drops the comments of the old file. It is refused while the file
  that `netd` read at its start was refused or unreadable.

### Messages

| Message | Meaning |
| --- | --- |
| `net0 is set up, but it has no link, or its driver is starting again` | The setting is in force and takes effect with the link |
| `net0 is set, but it was taken down; net up net0 brings it up again` | After `static`. The address is stored and used once `net0` is up. |
| `net0 is set, but it has no link or was taken down; if it was taken down, net up net0 brings it up again` | After `dhcp`. `netd` does not say which. `net up` does nothing about a missing link. |
| `no interface net0: no network device, or it is still starting` | There is nothing to change yet. `net up net0` makes `netd` look for a card again. |
| `net0 has no lease to renew: it is down or has a fixed address` | `renew` needs a running DHCP interface |
| `gateway G: not another machine on the network of ADDR/N` | See `static` above. Exit 2. |
| `/etc/net.conf was refused at boot (line N); fix the file first` | `save` would overwrite a file somebody wrote |
| `/etc/net.conf could not be read at boot; fix the file first` | The same, for a file that `netd` could not read |
| `/etc/net.conf was not saved: WHY` | `netd` could not write it, for example `read-only`. The settings still run. |
| `accepted, but the settings cannot be shown yet: WHY; run net to see them` | The change was made |
| `… run net to see whether the change was made` | `netd` went away or did not answer in time |
| `cancelled` | You pressed Esc in the admin box |
| `not allowed: change the network settings of net0` | The policy refused, or the password was wrong |
| `this program may not ask to change the network settings of net0` | The program's view lacks `/svc/privilege`, as under Fude's `only` |

### Exit codes

| Code | Meaning |
| --- | --- |
| 0 | Done |
| 1 | Refused, cancelled or failed |
| 2 | Bad command line, a bad address included |

## ifconfig

```text
ifconfig [-a | IFACE [COMMAND]]
```

| Command | Effect |
| --- | --- |
| (none), `-a` | Show every interface |
| `IFACE` | Show one |
| `IFACE inet ADDR/N` | Set a fixed address |
| `IFACE inet ADDR netmask MASK` | The same. `MASK` is dotted (`255.255.255.0`) or hexadecimal (`0xffffff00`), with its one bits first. |
| `IFACE up`, `IFACE down`, `IFACE dhcp` | As `net`'s |

```text
net0: flags=<UP> mtu 1500
	ether 52:54:00:12:34:56
	inet 10.0.2.15 netmask 0xffffff00 broadcast 10.0.2.255
```

`UP` is the only flag. `lo` shows no `ether` or `broadcast`. A /31 or /32
address shows no `broadcast`.

**`inet` keeps the gateway and the DNS servers** that the interface has now.
It therefore refuses, before it asks for a password, when

- the interface is not up and shows no address, as after `net down`, or when
  it has no link and never had a lease
  (`net0 is down or has no link; bring it up first or use net static`). An
  interface that only lost its link still shows its address, and takes the
  change;
- the gateway is not on the new network
  (`net0's gateway G cannot be reached from ADDR/N; use net static …`).

If the gateway or a DNS server goes away between the two, as while a lease
is renewed, nothing is changed and `ifconfig` says to try again. An
interface with no gateway gets the address, and a line that says which
network it can reach.

Changes last as `net`'s do, and `net save` keeps them. The exit codes are
`net`'s.

**Differences from BSD.** An address needs its `/N` or its `netmask`. There
are no aliases, no other address families, no `create` or `destroy`, and no
change of MTU, media or MAC address. `dhcp` is Sumi's addition.

## ping

```text
ping [-c COUNT] [-i SECONDS] [-W MS] [-s SIZE] HOST
```

`HOST` is a name or an address.

| Option | Meaning | Default |
| --- | --- | --- |
| `-c COUNT` | Stop after `COUNT` requests | No end |
| `-i SECONDS` | The time between requests, at least 1. Fractions are allowed. | 1 |
| `-W MS` | How long to wait for each reply, in milliseconds, above 0 | 10000 |
| `-s SIZE` | Bytes of data, 0 to 1472 | 56 |

`-W` counts from the moment the request has been sent. A reply that comes
later is not shown. If it comes while `ping` still runs, it counts as received,
and the statistics add `N packets out of wait time`. `ping` ends when the wait
for its last request is over, so a late reply to `ping -c 1` counts as lost.

```text
PING example.test (10.0.2.2): 56 data bytes
64 bytes from 10.0.2.2: icmp_seq=0 time=0.412 ms

--- example.test ping statistics ---
1 packets transmitted, 1 packets received, 0.0% packet loss
round-trip min/avg/max/stddev = 0.412/0.412/0.412/0.000 ms
```

An address on your network that nobody has prints no reply and no error. The
statistics show `100.0% packet loss`, and the exit code is 2.

**Ctrl+C** ends the run and prints the statistics. A second one kills the
program.

| Message | Meaning |
| --- | --- |
| `ping: sendto: No route to host` | `net0` has no address, or no gateway for this address. The run goes on. |
| `ping: sendto: No buffer space available` | The network card is not taking packets fast enough. The run goes on. |
| `ping: cannot resolve NAME: Unknown host` | The name has no IPv4 address |
| `ping: cannot resolve NAME: Host name lookup failure` | The lookup failed, for example with no DNS server |
| `ping: the network service went away` | `netd` ended. The next request opens a new socket. |

| Code | Meaning |
| --- | --- |
| 0 | At least one reply came |
| 2 | No reply came |
| 64 | Bad command line |
| 68 | The name could not be resolved |
| 69 | No network service |

**Differences from FreeBSD.** Reply lines have no `ttl`. There is no flood
(`-f`), no `-t`, `-S`, `-I`, `-q` or `-n`, and no interval below 1 second.
`--help` is the only long option.

## host

```text
host NAME
```

Prints `NAME has address A.B.C.D` for each address. The answer comes from
`dnsd`, so `localhost`, `/etc/hosts` and `dnsd`'s cache come before any DNS
server. A lookup takes at most 12 seconds.

| Output | Exit |
| --- | --- |
| `NAME has address …` | 0 |
| `Host NAME not found: 3(NXDOMAIN)` | 1 |
| `;; connection timed out; no servers could be reached` | 1 |
| `;; no servers could be reached` | 1 |
| `host: too many lookups are waiting; try again` | 1 |
| `host: 'NAME' is not a legal name` | 1 |
| An address in place of a name, or more than one name | 2 |

`NXDOMAIN` also stands for a name that exists but has no IPv4 address.
`dnsd` does not tell the two apart. `no servers could be reached` without
`timed out` means that no DNS server is known, or that `netd` or `dnsd` is
not running.

**Differences from BIND.** One name, IPv4 addresses only. No options, no
server argument, no reverse lookup, no other record types, and no line for
an alias.

## nc

```text
nc [-uvzN] [-w SECONDS] HOST PORT
nc -l [-uvN] [-w SECONDS] [ADDR] PORT
```

The first form connects. The second waits for one connection. Then `nc`
copies its standard input to the other side and what it receives to standard
output. Its own messages go to standard error. `PORT` is one number from 1
to 65535.

| Option | Meaning |
| --- | --- |
| `-l` | Listen. Without `ADDR`, on every address (0.0.0.0). |
| `-u` | UDP in place of TCP |
| `-w SECONDS` | Whole seconds, at least 1. Give up on connecting after this time, or end a connection on which nothing moved either way for this long. |
| `-z` | Only see whether a TCP port takes connections. Not with `-l` or `-u`. |
| `-v` | Say when it listens and when a connection is made |
| `-N` | At the end of standard input, tell the other side that no more comes |

**Listening** outside 127.0.0.0/8 asks for your password. Each run takes one
connection and then ends.

**When it ends.** A listener ends when the other side does, after it has
sent what it had read. A connecting `nc` ends once the other side and
standard input have both ended. At a terminal that takes **Ctrl+D**.

**`-z`** prints `Connection to HOST PORT port [tcp/*] succeeded!`, with or
without `-v`, and exits 0. A port that does not answer exits 1. The reason is
printed only with `-v`.

**`-w`**. `-w 0` is refused (`invalid timeout: '0'`). With `-l`, the wait for
a connection has no limit. An idle end is not an error, so the exit code
is 0.

**Input that is not sent.** With `-l`, or when `-w` ends an idle
connection, `nc` can end with standard input still unread or unsent and exit
0. Do not take exit 0 there as proof that the other side has everything.

**`-u`.** Each read of standard input becomes a datagram of at most 1472
bytes. A longer read becomes several. A listener talks to whoever sends
first. UDP has no end, so only `-w` or **Ctrl+C** stops it.

- `netd` holds at most 16 KiB and at most 32 datagrams per socket for sending.
  That is 11 full-size datagrams, or 32 small ones. When it is full, `nc` waits
  for room before it sends more.
- Datagrams may still be lost on the way without a word.
- `-u -v` says nothing on connecting, because nothing has been made. With
  `-l` it prints `Bound on …` and `Connection received on …`.

| Message | Meaning |
| --- | --- |
| `Connection to HOST PORT port [tcp/*] succeeded!` | With `-v` or `-z` |
| `Listening on ADDR PORT`, `Connection received on ADDR PORT` | With `-v -l` |
| `nc: connect to HOST port PORT (tcp) failed: WHY` | `Connection refused`, `Operation timed out`, `No route to host` and others |
| `nc: listen on ADDR port PORT (tcp) failed: WHY` | `cancelled`, `not allowed`, `Address already in use`, `Can't assign requested address`, `No buffer space available` (`netd` has no room to listen now), or `this program may not ask for a listen grant` under Fude's `only` |
| `nc: cannot resolve NAME: WHY` | The name lookup failed |
| `nc: the connection ended before all input was sent` | The other side ended while `nc` still had data. Exit 1. |
| `nc: cannot send: WHY` | What `nc` read could not be sent. With `-u` also a datagram that `netd` refuses, for example `No route to host`. |
| `nc: connection failed: WHY` | Receiving failed, for example `Connection reset by peer`. |
| `the network service has stopped, and the socket with it` | As `WHY`: `netd` ended while `nc` listened or used UDP. A TCP connection says `Connection reset by peer`. |

A reset that comes after the other side has already ended its half is not
seen.

| Code | Meaning |
| --- | --- |
| 0 | Done, or the port answered |
| 1 | A failure |
| 2 | Bad command line |

**Differences from OpenBSD.** No port ranges, no `-k`, no `-n`, `-p`, `-s`,
no proxies, no Unix sockets and no TLS.

## fetch

```text
fetch [-q] [-o FILE] [-T SECONDS] [--ca-cert=FILE] URL
```

| Option | Meaning |
| --- | --- |
| `-o FILE` | Save to `FILE`, or into it if it is a folder. `-` is standard output. |
| `-q` | Print nothing but errors |
| `-T SECONDS` | Whole seconds, at least 1, default 60. The limit on connecting and on each wait for the server, the TLS handshake included. |
| `--ca-cert=FILE` | For `https`: trust only the authorities in the PEM file `FILE`, not the system's. What an admin blocked stays blocked. |

`-T` applies to each wait anew. A download has no limit as a whole.

**URLs.** `http://HOST[:PORT][/PATH]` or `https://HOST[:PORT][/PATH]`, in visible
ASCII. Without `PORT` it is 80 for `http` and 443 for `https`. Any other scheme is
refused with `not an http:// or https:// URL`. A user name in the URL and an IPv6
address are refused.

**Redirects.** At most 5 are followed, on the same scheme or from `http` to
`https`. One from `https` to `http` is refused before the second server is
contacted, because anybody on the way could read or change the rest.

**`https`.** `fetch` offers TLS 1.3 and 1.2, and nothing older. It sends its
request only after it has checked the server's certificate: that it leads to a
trusted authority, that no key in what the server sent is blocked, and its dates
and its name. No option skips a check. A server that `fetch` refuses gets the reason
as a TLS alert, which its log may show. If the handshake fails, no other address of
the host is tried.

**Files that decide whom to trust.** `fetch` reads them once in a run, before it
looks up the first `https` server's name.

| Path | What | Read |
| --- | --- | --- |
| `/sys/share/certs/trusted.pem` | Mozilla's authorities for websites | Without `--ca-cert` |
| `/etc/certs/trusted/*.pem` | Authorities an admin added. Other names are ignored. | Without `--ca-cert` |
| `/etc/certs/blocked/*.pem` | Authorities an admin blocked. Any other name in the folder is a fault. | Always |
| `FILE` of `--ca-cert` | The only authorities to trust. A relative path starts at the current folder. | With `--ca-cert` |

- A file holds one or more certificates in PEM form. A marker is a line that is
  exactly `-----BEGIN CERTIFICATE-----` or `-----END CERTIFICATE-----`. Blanks after
  it and a Windows line end are allowed. Other lines outside a pair are text, but
  none may contain `-----`, `BEGIN CERTIFICATE`, `END CERTIFICATE` or a NUL byte.
- In `trusted.pem` alone, the line `Names: .tr` limits the next certificate to
  names under `.tr`.
- A block holds for the public key, in whatever certificate it comes.
  [What a block covers](../../administration/networking/trusted-authorities.md#what-a-block-covers)
  has its limit.
- A path that is missing or cannot be read, a file without a certificate and any
  other fault stop `fetch`. Under Fude's `only`, the folders are there only with
  `net`. A `FILE` must lie in a folder that `only` names.

**File name.** The last part of the URL's path, as written. A path with no
last part, and a URL with no path, save `fetch.out`. After a save, `fetch`
prints `NAME: N bytes` on standard error.

**An existing file** is replaced only once the whole new one has come. Until
then the new one is in `.fetch.XXXXXX.NAME` beside it, which needs the room.
The new file gets the old one's mode and belongs to you. Any failure leaves
the old file as it was.

**A new file** is written under its own name from the start. On a failure or
**Ctrl+C** it is removed. If no file of that name was there when `fetch` began
and another program puts one there meanwhile, `fetch` can delete or
overwrite that one.

**An early end.** What a connection that ends too soon leaves depends on how
the server marks the end of the page.

| The server | An early end |
| --- | --- |
| Gives a length (`Content-Length`) | Exit 1. What came is kept, and the message says where: `ended early, after X of Y bytes; what came is in FILE`. |
| Sends in chunks (`Transfer-Encoding: chunked`) | Exit 1, `ended early, after N bytes`. What came is removed. |
| Does neither, and closes the connection at the end, over `http` | It looks like the end of the page. `fetch` succeeds, and the part that came replaces an existing file. |
| The same over `https` | TLS has an end of its own. Without it: exit 1, `ended early, after N bytes`. What came is removed. |

A page that came whole by its length or its chunks is a success, with or without
TLS's own end. Every other failure, a timeout included, removes what came.

**Ctrl+C** prints `fetch: transfer interrupted; NAME was removed`, or
`NAME is unchanged` when it was replacing a file, and exits 1. A second one
kills the program, which can leave the unfinished file behind.

| Message | Meaning |
| --- | --- |
| `fetch: URL: 404 Not Found` | Any status other than success or a redirect. Nothing is saved. |
| `…; NAME was removed`, `…; NAME is unchanged` | What became of the file |
| `NAME: Permission denied` | You may not write there. The message names the file even when it is the folder that refuses. |
| `fetch: URL: refused a redirect to URL, which is not encrypted` | From `https` to `http` |
| `fetch: HOST: the certificate is for another name (NAME)` | `HOST` is not among the certificate's names. At most three are shown, then `and N more`. `none` if it has none. |
| `fetch: HOST: the certificate is from an authority this system does not trust` | It leads to none of the trusted authorities, or the server did not send what lies between |
| `fetch: HOST: the certificate's authority is blocked in /etc/certs/blocked` | A certificate the server sent has a blocked key, its own included, or it leads to a blocked authority and to no trusted one |
| `fetch: HOST: the certificate expired on DATE` | `DATE` is a day in UTC, as in `Fri 11 Dec 2026` |
| `fetch: HOST: the certificate is not valid before DATE` | The same |
| `fetch: HOST: the secure connection failed: WHY` | Any other failure of TLS, in the TLS library's words. In the handshake also `the server ended it` or a failure of the network, such as `Connection reset by peer`. |
| `fetch: HOST: Operation timed out` | The server was silent in the handshake for longer than `-T` |
| `fetch: this system does not know the date, so it cannot check certificates` | The kernel has no date ([X11](../../invariants.md#9-hardware)) |
| `fetch: cannot use PATH: WHY` | A fault in one of the files above. [What each `WHY` means](../../administration/networking/trusted-authorities.md#when-https-refuses-every-site). |

| Code | Meaning |
| --- | --- |
| 0 | The whole page came |
| 1 | Any failure, a URL it cannot use included |
| 2 | Bad command line |

**Differences from FreeBSD.** One URL per run. `http` and `https` only. No
`--no-verify-peer` and no `--no-verify-hostname`: the check of the certificate
cannot be switched off. `--ca-cert` is there for a private server. No resume (`-r`,
`-R`), no `-a`, no `-m`, no progress display, and the file's time is not set
from the server's.

## Evidence

The options come from `user-std/tools/src/specs.rs`, which the commands'
`--help` prints. Parsing, output and messages are tested on the host in the
modules named under `sources` and in `user-std/tools/tests/`. In test boots
of 22 December 2026, on x86 and aarch64, the commands ran against servers in
the guest and on the host. `net` went through `down`, `up`, `save` and
`renew` with the admin box, and `nc -l` through a cancelled and a granted
request. NET5, NET7 and NET8 in the
[invariants](../../invariants.md#18-network-phase-11) give the details.

These behaviours came after those boots: `-z` without `-v` printing its line,
**Ctrl+C** in `fetch`, `net static`, `net dhcp`, `No route to host` from an
interface that is up but has no gateway, and `ping` to an address that nobody
has. They ran in later boots of that day, on both architectures, with the
code of commit `9c132226`. `nc` and `fetch` moved onto `std::net` after that.
The same steps passed again on both architectures with commit `4ad9f760`. That
`net` and `net route` show no gateway when a lease's is outside its network is
tested on the host only: no test boot has such a lease. `fetch` and `net save`
on a full disk, and `ifconfig`'s changes, have not been tried in a guest.

`fetch` with `https` came after all of these. It is tested on the host, against
servers on the same machine with test certificates, in `user-std/tools/src/http.rs`,
`user-std/tools/src/fetch.rs` and `user-std/sumi-tls/src/tests/`. In test boots of 23
December 2026, on both architectures, it fetched good pages and gave the messages
for another name, an unknown and a blocked authority, both dates and an early end.
`cannot use PATH`, a missing date and a refused redirect were not tried there, and no
real website was contacted. NET12 to NET14 give the rules.

## Related

- [Use the network](../../users/networking/network-tools.md)
- [How the network gets its settings](../../administration/networking/network-settings.md)
- [Decide who may listen on the network](../../administration/networking/listen-grants.md)
- [Decide whom programs trust for https](../../administration/networking/trusted-authorities.md)
- [`/etc/net.conf`](net-conf.md) and [the `/svc/net` protocol](net-service-protocol.md)
