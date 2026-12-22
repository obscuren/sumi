---
title: /etc/net.conf
description: Syntax, defaults, address and gateway rules, refusals and saving of netd's settings.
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
  - crates/sumi-proto/src/net.rs
status: current
verified_at: "9502bcf4d80f41e530ac50a30460972eba75b0b9"
---

# /etc/net.conf

This page describes how `netd` reads the file at revision `9502bcf4` (phase 11,
milestone 4). `netd` reads it once each time it starts, and writes it only for
`net save`. The file says how each interface gets its IPv4 address and whether the machine
answers pings. With no file, `net0` uses DHCP. For tasks, see
[how the network gets its settings](../../administration/networking/network-settings.md).

## Syntax

```text
net0 = dhcp
net0 = dhcp dns D [D [D]]
net0 = dhcp fallback static A.B.C.D/N [gateway G] [dns D [D [D]]]
net0 = dhcp dns D [D [D]] fallback static A.B.C.D/N [gateway G] [dns D [D [D]]]
net0 = static A.B.C.D/N [gateway G] [dns D [D [D]]]
net0 = down SETTING
answer_ping = yes|no
```

Each line holds one interface, written as `name = setting`, or `answer_ping`. The line is split at its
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
| `answer_ping` | `yes` or `no`, in lowercase, on at most one line. See [`answer_ping`](#answer_ping). |

An address is a dotted quad of four decimal parts. Each part has one to three digits
and a value from 0 to 255. A part has no leading zero: `010.0.2.15` is refused, because
some systems read `010` as octal. A lone `0` is fine. A prefix length follows the same
rule. `/24` and `/0` are accepted, `/024` and `/+24` are refused. The network tools and
[`/etc/hosts`](hosts-file.md) refuse leading zeros too.

### Address rules

| Field | Refused |
| --- | --- |
| Interface address, gateway | 0.0.0.0/8, 127.0.0.0/8 and 224.0.0.0/3, which covers multicast, reserved and 255.255.255.255 |
| DNS server | 0.0.0.0/8 and 224.0.0.0/3. A loopback server, such as 127.0.0.1, is allowed. |

The prefix length is not compared with the interface address, so `10.0.2.15/0` is
accepted.

### Gateway rule

A gateway must also be another machine on the interface's own network, as the address and
prefix give it. `netd` could not reach any other. The rule holds for `static` and for a
`fallback`, and the same rule applies to a `Configure` request and in `net static`.

| Prefix | Refused gateway |
| --- | --- |
| /0 to /30 | An address outside the network, the interface's own address, and the network's first (network) and last (broadcast) address |
| /31 | Anything but the other address of the pair |
| /32 | Every gateway |

A gateway from a DHCP lease that breaks the rule is not used. The lease's address and DNS
servers still apply, without a gateway: `net` shows none, and there is no route beyond the
network. `netd` logs `netd: net0 lease: gateway G not used: not on the network of A.B.C.D/N`.

### answer_ping

With `answer_ping = no`, `netd` answers no echo request (ping) to any address of the
machine, on `net0` or on `lo`. The default is `yes`. A ping to a broadcast address is
never answered. The setting does not affect pings that programs on this machine send. No
command changes it. `net` shows it as `pings: answered` or `pings: not answered`.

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
DNS server rule, with a log line for each.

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
| `bad address` | The address does not parse, has a leading zero, or breaks the address rules. |
| `bad prefix length` | The prefix is not 0 to 32, or has a leading zero. |
| `missing gateway address`, `bad gateway address` | `gateway` has no address, or a bad one. |
| `the gateway is not another machine on the interface's network` | The gateway breaks the [gateway rule](#gateway-rule). |
| `gateway named twice` | A second `gateway` word. |
| `unknown word after the address` | Any other word after the static address, such as `mtu`. |
| `missing DNS server` | `dns` with no server after it. |
| `more than three DNS servers` | Four or more servers. |
| `answer_ping: expected yes or no` | Any other value, `No` included. |
| `answer_ping named twice` | A second `answer_ping` line. |
| `bad DNS server address` | The server does not parse or breaks the DNS server rule. Any word after `static … dns`, including `gateway`, is read as a server. |

**Warning.** A refused file is ignored as a whole. `down` and `answer_ping = no` have no
effect either, and `net0` comes up on DHCP. Without a DHCP server it gets no address, not
even a written `fallback`.

`net` shows a refused file as `settings: /etc/net.conf was refused (line N); defaults`.

## Saving

`netd` writes the file only when asked to `Save`, which `net save` does (ruling R2). See the
[`/svc/net` protocol](net-service-protocol.md#save). A `Configure` request, and so
`net dhcp`, `static`, `up` and `down`, changes the running settings and leaves the file
alone. Those changes are lost when `netd` stops.

The new file begins with this header line:

```text
# Written by netd on net save: the settings running then.
```

After the header comes one line per interface that the file named or a request changed, in
sorted name order, in the syntax above. `answer_ping = no` follows if it is set. Comments
from the old file are not kept. `netd` writes `/etc/net.conf.new` with mode 0644, syncs it and
renames it over `/etc/net.conf`.

| Result | Reply | Log |
| --- | --- | --- |
| Saved | `OK` | `netd: settings saved to /etc/net.conf` |
| The file was refused or unreadable when `netd` started | `UNAVAILABLE`, `refused at boot (line N)`. Line 0 stands for unreadable. | `netd: settings not saved to /etc/net.conf: refused at boot (line N)` |
| `/etc` cannot be written | `UNAVAILABLE`, `read-only` or the error | `netd: settings not saved to /etc/net.conf: …` |

If saving fails, the old file stands, no `.new` file is left, and the running settings go
on. A repaired file is read when `netd` next starts. Until then `Save` keeps refusing.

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

# Answer no pings
answer_ping = no
```

Each block above is a choice. A file may have only one `net0` line.

A file that is refused, because 10.0.3.1 is not on 10.0.2.0/24:

```text
net0 = static 10.0.2.15/24 gateway 10.0.3.1
```

```text
netd: /etc/net.conf line 1: the gateway is not another machine on the interface's network; net0 uses DHCP
```

## Evidence

The parser is host-tested in `user-std/netd/src/tests.rs`
(`conf_parses_the_three_forms_and_refuses_the_rest`, `conf_text_round_trips_and_saves`,
`dhcp_with_dns_servers_parses_and_round_trips`, `leading_zero_refuses_the_file`,
`leading_zero_prefix_refuses_the_file`, `answer_ping_parses`, `text_keeps_answer_ping`,
`gateway_must_be_another_machine_on_the_network`,
`file_with_an_unreachable_gateway_is_kept`). Saving is tested in
`user-std/netd/src/sockets.rs` (`configure_does_not_write_the_file`,
`save_writes_the_running_settings`, `save_refused_after_a_refused_file`,
`save_failure_leaves_running_settings`). The login boots of 22 December 2026 read a
`dhcp dns` line and saved twice, on x86 and aarch64. The gateway rule and
`answer_ping = no` have run on the host only. Invariant NET5 covers who may change the
settings and save them.
