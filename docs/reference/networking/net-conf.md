---
title: /etc/net.conf
description: Syntax, defaults, address rules, refusals and write-back of netd's interface settings.
audience: reference
subsystem: networking
topic: net-conf
order: 10
sources:
  - user-std/netd/src/conf.rs
  - user-std/netd/src/configure.rs
  - user-std/netd/src/program.rs
  - user-std/netd/src/iface.rs
  - user-std/netd/src/tests.rs
status: current
verified_at: "f5916cfe25765d0ac8727ca5d834689d533db960"
---

# /etc/net.conf

This page describes how `netd` reads the file at revision `f5916cfe` (phase 11,
milestones 1 to 3). `netd` reads it once each time it starts. The file says how each
interface gets its IPv4 address. With no file, `net0` uses DHCP.

## Syntax

```text
net0 = dhcp
net0 = dhcp dns D [D [D]]
net0 = dhcp fallback static A.B.C.D/N [gateway G] [dns D [D [D]]]
net0 = dhcp dns D [D [D]] fallback static A.B.C.D/N [gateway G] [dns D [D [D]]]
net0 = static A.B.C.D/N [gateway G] [dns D [D [D]]]
net0 = down SETTING
```

Each line holds one interface, written as `name = setting`. The line is split at its
first `=`, and spaces around either side are optional. A `#` starts a comment that runs
to the end of the line. Blank lines and comment lines are skipped. Words are separated
by whitespace and are case-sensitive, so `Down` and `DHCP` are refused.

| Element | Rule |
| --- | --- |
| `name` | `net` followed by one or more ASCII digits, at most 15 bytes. Names are matched exactly, so `net00` is not `net0`. `lo` is fixed and is no key. |
| `dhcp` | Take the address, prefix, gateway and lease from DHCP. |
| `dns D …` after `dhcp` | One to three DNS servers that replace any servers a lease offers. The list ends at `fallback` or at the end of the line. |
| `fallback static …` | A fixed setting that applies after 10 s with no DHCP lease. It stays until a lease arrives. |
| `static A.B.C.D/N` | A fixed address with a prefix length `N` from 0 to 32. |
| `gateway G` | The default gateway. It may appear once and must come before `dns`. |
| `dns D …` after `static` | One to three DNS servers. Every word after `dns` is read as a server, so `dns` ends the line. |
| `down` | Only as the first word of the setting. It marks the interface down (see below). |

An address is a dotted quad of four decimal parts. Each part has one to three digits
and a value from 0 to 255. Leading zeros are read as decimal, so `010.0.2.15` is
10.0.2.15. A prefix length is an unsigned decimal; `024` is 24 and `+24` is refused.

### Address rules

| Field | Refused |
| --- | --- |
| Interface address, gateway | 0.0.0.0/8, 127.0.0.0/8 and 224.0.0.0/3, which covers multicast, reserved and 255.255.255.255 |
| DNS server | 0.0.0.0/8 and 224.0.0.0/3. A loopback server, such as 127.0.0.1, is allowed. |

The prefix length is not compared with the address, so `10.0.2.15/0` is accepted.

## Defaults

| Situation | `net0` setting |
| --- | --- |
| No file | `dhcp` |
| File with no `net0` line | `dhcp` |
| File refused (see below) | `dhcp` |
| File that exists but cannot be read | `dhcp` |

Without `down`, an interface is up. With `down`, `netd` starts the interface with no
address, no route and no DHCP. The setting after `down` is kept for later use.

Lines for `net1` and higher numbers are parsed and kept. `netd` serves only `net0` today,
so those lines have no effect.

DNS servers on `net0` come from the line while the setting is `dhcp dns …`. Once the
fallback applies, they come from the fallback. With plain `dhcp`, they come from the
lease. `netd` keeps at most the first three servers of a lease and drops any outside the
DNS server rule.

## Refusals

One bad line refuses the whole file. `netd` then logs the line number and the reason, and
`net0` uses DHCP:

```text
netd: /etc/net.conf line N: <reason>; net0 uses DHCP
```

A file that exists but cannot be read logs `netd: cannot read /etc/net.conf: <error>;
net0 uses DHCP`.

| Reason | Cause |
| --- | --- |
| ``expected `name = setting` `` | The line has no `=`. |
| `unknown interface` | The key is not `net` and digits, or it is `lo`. |
| `missing setting` | Nothing follows `=`, or only `down` does. |
| `expected dhcp, static or dhcp fallback static` | Unknown first word, a repeated or misplaced `down`, `fallback` without `static`, or words left over after `dhcp`. |
| `interface named twice` | A second line for the same interface. The error names the second line. |
| `missing address` | `static` with nothing after it. |
| `expected A.B.C.D/N` | The address has no `/N`. |
| `bad address` | The address does not parse, or breaks the address rules. |
| `bad prefix length` | The prefix is not 0 to 32. |
| `missing gateway address`, `bad gateway address` | `gateway` has no address, or a bad one. |
| `gateway named twice` | A second `gateway` word. |
| `unknown word after the address` | Any other word after the static address, such as `mtu`. |
| `missing DNS server` | `dns` with no server after it. |
| `more than three DNS servers` | Four or more servers. |
| `bad DNS server address` | The server does not parse or breaks the DNS server rule. Any word after `static … dns`, including `gateway`, is read as a server. |

**Warning.** A key the parser does not know refuses the whole file. The
`answer_ping = no` key from ruling R3 is not built yet. Writing it today refuses the
file and puts `net0` on DHCP. Milestone 4 is scheduled to add it.

## Write-back

At this revision `netd` rewrites the file whenever a `Configure` request changes a
setting or takes an interface down or up. See the
[`/svc/net` protocol](net-service-protocol.md#configure). Three requests write nothing:
`Dhcp` when `net0` already uses DHCP with no DNS servers set on the line, `Down` when it
is down, and `Up` when it is up. A `Static` request is always written, even when it
repeats the current setting.

The new file begins with this header line:

```text
# Written by netd when a setting changes (net, ifconfig).
```

After the header comes one line per interface, in sorted name order, in the syntax above.
Comments from the old file are not kept. `netd` writes `/etc/net.conf.new` with mode
0644, syncs it and renames it over `/etc/net.conf`. If any step fails, `netd` removes the
`.new` file and leaves the old file untouched. The `Configure` is then answered
`UNAVAILABLE` and nothing changes. `netd` logs `netd: cannot write /etc/net.conf:
<error>; nothing changed`.

**Warning.** After a refused file, `netd` holds the default settings. The next
`Configure` that changes something overwrites the refused file with those settings plus
the change. Fix a refused file before you change settings over `/svc/net`.

Ruling R2 is scheduled to change this behaviour in milestone 4. `Configure` will change
the running system only, and a separate `net save` request will write the file.

## Examples

```text
# DHCP with a hand-set resolver on loopback
net0 = dhcp dns 127.0.0.1

# Fixed address, gateway and two servers
net0 = static 10.0.2.15/24 gateway 10.0.2.2 dns 10.0.2.3 1.1.1.1

# DHCP, with a fixed address after 10 s without a lease
net0 = dhcp fallback static 192.168.1.9/24 gateway 192.168.1.1

# Kept down at start; its setting is used when brought up
net0 = down static 10.0.2.15/24
```

The parser and write-back are host-tested in `user-std/netd/src/tests.rs`
(`conf_parses_the_three_forms_and_refuses_the_rest`, `conf_text_round_trips_and_saves`,
`dhcp_with_dns_servers_parses_and_round_trips`). Invariant NET5 covers who may change
the file over the protocol.
