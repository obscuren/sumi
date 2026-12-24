---
title: How names are resolved
description: Where dnsd finds an address, how to change its sources and read failures.
audience: administration
subsystem: networking
topic: name-resolution
status: current
verified_at: "461c0b692a72fb7d5ca3bdb659723908851fe00f"
order: 20
sources:
  - user-std/dnsd/src/main.rs
  - user-std/dnsd/src/program.rs
  - user-std/dnsd/src/resolver.rs
  - user-std/dnsd/src/hosts.rs
  - user-std/dnsd/src/name.rs
  - user-std/dnsd/src/cache.rs
  - user-std/dnsd/src/limits.rs
  - user-std/dnsd/src/tests.rs
  - user-std/netd/src/conf.rs
  - user-std/netd/src/iface.rs
  - user-std/netd/src/program.rs
  - user-std/netd/src/tests.rs
  - crates/sumi-proto/src/dns.rs
  - user/conf/services-system.conf
  - user-std/tools/src/host.rs
  - user-std/tools/src/bin/host.rs
  - user-std/tools/src/net/
  - user-std/sumi-http/src/host_port.rs
---

# How names are resolved

A program asks for `example.org` and gets an address, an error or nothing for
twelve seconds. This page explains where the answer comes from, how to change
those sources safely and how to read each failure.

Every name lookup goes to `dnsd`, the name service at `/svc/dns`. `init`
starts it after `netd` and restarts it if it stops. You do not configure
`dnsd` itself. You change what it reads: `/etc/hosts` and the DNS servers
that `netd` reports.

Two commands show what happens. `host NAME` looks a name up in the same way as
every other program. `net dns` lists the DNS servers in use.

```sh
host build.lan
net dns
```

## Where an answer comes from

`dnsd` tries these sources in order and stops at the first that answers.

1. **The name itself.** A name longer than 253 bytes, an empty label, a label
   over 63 bytes or a character other than a letter, digit, `-` or `_` is
   refused as `INVALID`. A final `.` is dropped and case is ignored, so
   `Example.ORG.` and `example.org` are the same name.
2. **Built-in names.** `localhost` and any name ending in `.localhost` are
   127.0.0.1. A dotted quad such as `10.0.2.15` is its own address. Neither
   can be changed by `/etc/hosts`.
3. **`/etc/hosts`.** See [Edit /etc/hosts](#edit-etchosts).
4. **The cache.** `dnsd` keeps up to 512 names it learned from DNS servers.
   A found name is kept for the server's TTL, held between 5 seconds and one
   day. A name the server says does not exist is kept for 30 seconds.
5. **DNS servers.** `dnsd` asks the first three servers `netd` reports, each
   for 2 seconds, in order, and then all of them a second time. A query
   therefore ends within 12 seconds, or sooner if the program asked for less.

The cache is in memory only. It is empty after `dnsd` restarts or the machine
restarts, and there is no command to clear it. To make a name answer
differently at once, put it in `/etc/hosts`, which is read before the cache.

## Before you change anything

**Prerequisites.** A console session on the machine, and an account that the
privilege policy lets use `sudo`. `/etc` belongs to root, so both files below
are changed with `sudo`, which asks for your own password in the admin box.

**Who is affected.** Every program on the machine resolves names through the
same `dnsd`. A wrong entry misdirects every program that asks for that name.

**Check the starting state.** Save copies before you edit, so that you can go
back exactly.

```sh
cat /etc/hosts
cat /etc/net.conf
sudo cp /etc/hosts /etc/hosts.before
sudo cp /etc/net.conf /etc/net.conf.before
```

Either file may be missing. A missing `/etc/hosts` names nothing. A missing
`/etc/net.conf` means `net0` uses DHCP and the DNS servers the lease offers.
In that case skip the copy and note that the file was absent.

## Edit /etc/hosts

Use `/etc/hosts` for a few fixed names, such as a test server on your
network. Each line is an address followed by one or more names. A `#` starts
a comment that runs to the end of the line.

```text
# Test machines
10.0.2.100   echo.test
192.168.1.20 build.lan build
```

Open it with `sudo kibi /etc/hosts`. The rules are strict, and `dnsd` skips a
whole line that breaks any of them, keeping the rest of the file.

- The address must be an IPv4 dotted quad with no leading zeros. `010.0.0.1`,
  `300.1.1.1` and IPv6 addresses are skipped.
- Every name on the line must follow the name rules above. One bad name
  skips the whole line, including its good names.
- A name listed on several lines gets each address once, in file order, up to
  16 addresses.
- Only the first 64 KiB of the file are read. A line cut at that limit is
  dropped. At most 1024 names are kept.

`dnsd` checks the file's size and modification time at every lookup and
rereads it when either changed. No restart is needed. Programs are told that
an answer from `/etc/hosts` may be kept for 5 seconds, so a program that
caches answers sees your change within that time.

## Set the DNS servers

`dnsd` uses the servers `netd` reports for its interfaces. Which servers those
are depends on `net0`'s line in `/etc/net.conf`.

| Line in `/etc/net.conf` | DNS servers used |
| --- | --- |
| No file, no `net0` line, or `net0 = dhcp` | The servers the DHCP lease offers |
| `net0 = dhcp dns 10.0.2.3` | The servers on the line, while the address comes from DHCP |
| `net0 = static 10.0.2.15/24 gateway 10.0.2.2 dns 10.0.2.3` | The servers on the line |
| `net0 = dhcp dns 10.0.2.3 fallback static 192.168.1.9/24 dns 192.168.1.1` | The line's servers on DHCP, the fallback's once DHCP has not answered for 10 seconds |

The `dns` keyword takes one to three addresses. A DNS server may be on
loopback, such as a local test server at 127.0.0.1. With `dhcp dns`, the
line's servers apply as soon as `netd` reads the setting, before any lease,
and replace any servers a lease offers.

> **Warning.** `netd` refuses the whole file if any line is bad. It then
> logs the line number and runs `net0` on plain DHCP, which may give `net0` a
> different address from the one you wrote. Run `net` after the restart and
> check its `settings` line.

`netd` reads `/etc/net.conf` only when it starts. After saving the file,
restart the machine with `sudo reboot`.

To change the servers at once, you have to set a fixed address with them. Run
`net` first, and use the address and the gateway that it shows now. Only the
servers after `dns` are new.

> **Warning.** This turns DHCP off. The DHCP server no longer hears from this
> machine, and may give its address to another one once the lease ends. Use it
> for a short time, or with an address that is reserved for this machine.

```sh
net static net0 10.0.2.15/24 gateway 10.0.2.2 dns 10.0.2.3
```

This lasts until `netd` restarts, unless you run `net save`. No command sets
servers beside DHCP. Worse, `net dhcp net0` drops the servers of a `dhcp dns`
line and uses the lease's, until the next restart. `net save` after it
removes them from the file as well. See
[How the network gets its settings](network-settings.md).

`dnsd` notices new servers by itself, because `netd` sends no change notice.
`dnsd` asks `netd` for the list when it starts and whenever it reconnects. It
asks again before a lookup that needs a server when the list is more than
5 seconds old, or empty and more than a second old. A round of tries with no
answer prompts the same check.

## Check the result

Look the name up.

```sh
host echo.test
```

`echo.test has address 10.0.2.100` is the answer, one line for each address.
Anything else is explained under [Read the failures](#read-the-failures).

`host` prints an answer from `/etc/hosts` and one from a server alike. To see
which servers `dnsd` can ask, run `net dns`.

For more, read the system log on a console, with `bootlog`. After a restart, look for these
lines.

```sh
bootlog | grep netd
bootlog | grep dnsd
```

| Line | Meaning |
| --- | --- |
| `netd: net0 lease 10.0.2.15/24 gateway 10.0.2.2 dns 10.0.2.3 (86400 s)` | DHCP answered. The `dns` part shows the servers `dnsd` will use, the line's servers when it says `dhcp dns`. |
| `netd: net0 static 10.0.2.15/24 gateway 10.0.2.2 dns 10.0.2.3` | A fixed address applies. The `dns` part shows the servers `dnsd` will use. |
| `netd: /etc/net.conf line 2: …; net0 uses DHCP` | The file was refused. Fix the named line. |
| `dnsd: serving /svc/dns` | `dnsd` is up and answering. |
| `dnsd: netd gone; opening /svc/net again` | `netd` stopped. Lookups that need a server fail until `dnsd: /svc/net open again`. |
| `dnsd: dropped a reply with another id` | A reply did not match its query and was ignored. Occasional lines are harmless. Many may mean a misbehaving server or someone on the network sending forged replies. |
| `dnsd: /etc/hosts: …; the last copy stands` | `/etc/hosts` could not be read. The previous copy is still used. |

`dnsd` logs at most 8 trouble lines in 10 seconds and then reports how many
it left out.

## Read the failures

A program sees one of these results. `host` prints the line in the second
column. Programs built on the `sumi-net` client crate see the error in the last
one.

| Result | `host` says | When | Client error |
| --- | --- | --- | --- |
| `NOT_FOUND` | `Host NAME not found: 3(NXDOMAIN)` | A server said the name does not exist, or it has no IPv4 address. `dnsd` does not tell the two apart. Kept for 30 seconds. | `NotFound` |
| `TIMED_OUT` | `;; connection timed out; no servers could be reached` | No server gave a usable answer in time. This includes every server failing, for example with `SERVFAIL` or a truncated reply, and every server staying silent. | `TimedOut` |
| `UNAVAILABLE` | `;; no servers could be reached` | `dnsd` knows no server, or `netd` is gone. Answered at once. `host` says the same when `dnsd` itself is not running. | `Unreachable` |
| `BUSY` | `host: too many lookups are waiting; try again` | The asking app already has 8 lookups waiting, or all apps together have 32. | `Busy` |
| `INVALID` | `host: 'NAME' is not a legal name` | The name breaks the name rules. | `Invalid` |

Use what `host` says to decide where to look.

- **`not found: 3(NXDOMAIN)` for a name you just added to `/etc/hosts`.**
  Check the line for a leading zero or a bad name, which skips the whole line.
- **`no servers could be reached` for every name.** Run `net dns`. With no lease
  and no `dns` on the line, `netd` reports no servers. A machine without a
  network card has no servers at all.
- **`connection timed out` for every name.** The servers are known but
  unreachable or failing. Check the addresses that `net dns` lists.
- **`too many lookups are waiting`.** One program is making too many lookups at
  once. Other apps keep their own share, so they are not blocked by it.

## Roll back

Both changes are reversible from the copies you saved.

```sh
sudo cp /etc/hosts.before /etc/hosts
sudo cp /etc/net.conf.before /etc/net.conf
sudo reboot
```

The `/etc/hosts` copy takes effect at the next lookup. The `/etc/net.conf` copy
takes effect after the restart. If `/etc/net.conf` was absent before, remove
it with `sudo rm /etc/net.conf` instead, and `net0` returns to plain DHCP.
Any name that a wrong server answered stays in the cache for its TTL, at most
one day, unless `/etc/hosts` names it or the machine restarts.

If the copies are lost, an empty `/etc/hosts` and a missing `/etc/net.conf`
are always a safe state: names come from the DHCP lease's servers only.

## Evidence and limits

`dnsd`'s answers are checked on the host in `user-std/dnsd/src/tests.rs`, and
`host`'s output in `user-std/tools/src/host.rs`. The login boots of 22 December
2026, on x86 and aarch64, ran `host` on a name from `/etc/hosts` and on one
that the test server denied. No boot sends a query to a server outside the
guest. The commands on this page were not typed as written here.

## Related

- [Resolving names from a program](../../developers/networking/resolving-names.md)
- [Network commands](../../reference/networking/network-commands.md#host)
- [How the network gets its settings](network-settings.md)
- [How `dnsd` checks replies](../../internals/networking/dnsd.md)
- [Networking overview](../../subsystems/networking/README.md)
