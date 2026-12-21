---
title: How the network gets its settings
description: Read and change net0's address and DNS servers, and restart the card's driver safely.
audience: administration
subsystem: networking
topic: network-settings
status: current
verified_at: "f5916cfe25765d0ac8727ca5d834689d533db960"
order: 10
sources:
  - user-std/netd/src/main.rs
  - user-std/netd/src/program.rs
  - user-std/netd/src/conf.rs
  - user-std/netd/src/configure.rs
  - user-std/netd/src/conns.rs
  - user-std/netd/src/iface.rs
  - user-std/netd/src/tests.rs
  - user-std/netd/src/sockets.rs
  - user-std/privd/src/lib.rs
  - user-std/privd/src/tests.rs
  - crates/sumi-proto/src/net.rs
  - crates/sumi-proto/src/privilege.rs
  - crates/sumi-config/src/lib.rs
  - crates/sumi-config/src/session_view.rs
  - user/conf/policy.conf
  - user/conf/services-system.conf
  - user/conf/drivers.conf
  - user-std/tools/src/bin/devctl.rs
---

# How the network gets its settings

The machine has the wrong address, the wrong DNS server or no network at
all. This page explains where `net0`, the network card's interface, gets
its settings. It shows how to change them today, with what authority, and
whether the change survives a restart. It also covers restarting the card's
driver without losing connections.

Two programs share the work. `virtio-net` is the card's driver, which
`devd` starts. `netd` is the network service. It holds the card, runs the
TCP/IP stack and gives `net0` its address. The second interface, `lo`, is
loopback at 127.0.0.1 and cannot be changed.

> **Note.** Sumi has no network tool yet. `net`, `ifconfig` and `ping`
> arrive in milestone 4. Until then you read the settings from the file and
> the system log, and change them by editing the file. The sections below
> say exactly what is possible now.

## What happens at boot

`init` starts `netd` after `kurafsd` and `accountd` and before `privd`.
`netd` then does the following.

1. It reads `/etc/net.conf` once. With no file, or no `net0` line, `net0`
   uses DHCP. A file with any malformed line is refused whole. `netd` logs
   the line number and runs `net0` on plain DHCP.
2. It opens `/dev/net0`, the driver's node, waiting up to 2 seconds. On a
   machine with no card it logs `netd: no network device` and serves `lo`
   alone. The ARM machine is in this state today.
3. It brings `net0` up and logs `netd: net0 up, mac <mac>`. It then applies
   the setting: a fixed address at once, or DHCP.
4. On DHCP it logs each lease as
   `netd: net0 lease 10.0.2.15/24 gateway 10.0.2.2 dns 10.0.2.3 (86400 s)`.
   If a fallback is written and DHCP has not answered for 10 seconds, the
   fallback address applies. A later lease replaces it.

`netd` never reads the file again while it runs. A system built from this
repository ships no `/etc/net.conf`, so a new machine uses DHCP.

## The settings file

`/etc/net.conf` has one line per interface. A `#` starts a comment that
runs to the end of the line. The only interface you can name is `net0`.

```text
net0 = dhcp
net0 = static 10.0.2.15/24 gateway 10.0.2.2 dns 10.0.2.3
net0 = dhcp dns 10.0.2.3
net0 = dhcp fallback static 192.168.1.9/24 gateway 192.168.1.1
net0 = down static 10.0.2.15/24
```

Use one of these forms.

- `dhcp` takes the address, gateway and DNS servers from DHCP.
- `static` sets a fixed address. `gateway` and `dns` are optional.
- `dhcp dns` takes the address and gateway from DHCP and the DNS servers
  from the line, even before a lease and in place of any a lease offers.
- `dhcp fallback static` uses DHCP, then the fixed address if DHCP stays
  silent for 10 seconds. The fallback may name its own `dns` servers.
- `down` before any setting starts `net0` with no address, no route and
  no DHCP. The setting is kept for when `net0` is brought up.

The rules are strict, and one broken line refuses the whole file.

- The address, gateway and each DNS server are dotted quads. Each part is
  read as a decimal number, so `010` is 10.
- An address or gateway must be a host's address. Anything in 0.0.0.0/8,
  127.0.0.0/8 or from 224.0.0.0 up is refused. A DNS server may also be on
  loopback, such as a local test server at 127.0.0.1.
- The prefix after `/` is 0 to 32.
- `gateway` comes before `dns`, and `dns` takes one to three addresses.
- `net0` may appear on only one line. `lo`, `eth0` and any name other than
  `net` followed by digits are refused. A line for `net1` is accepted but
  does nothing, because `netd` has no such interface.

DHCP leases are checked too. A lease whose address breaks these rules is
ignored and logged as `netd: net0 lease … ignored: …`. A lease's DNS server
that breaks them is dropped and logged as
`netd: net0 lease: DNS server … ignored`.

How name lookups use these DNS servers is explained in
[How names are resolved](name-resolution.md).

## Before you change anything

**Prerequisites.** A console session and an account in the `admin` group.
`/etc` belongs to root, so you edit with `sudo`, which asks for your own
password in the admin box.

**Who is affected.** Every program on the machine uses `net0`. A wrong
address cuts off every connection to and from other machines, including any
remote session. Loopback keeps working.

**Risks.** A refused file silently falls back to plain DHCP, which may give
a different address from the one you wrote. A fixed address that another
machine already uses causes conflicts on the network.

**Check the starting state.** Save a copy first so that you can go back
exactly.

```sh
cat /etc/net.conf
bootlog | grep netd
sudo cp /etc/net.conf /etc/net.conf.before
```

If `/etc/net.conf` is missing, skip the copy and note that it was absent.
The `netd` lines show the address `net0` holds now.

**When to stop.** Stop if `bootlog` shows `netd: no network device`. There
is no card to configure. Also stop if you reach this machine only over the
network and have no console to fall back on.

## Change a setting by editing the file

This is the one way an administrator can change a setting today.

1. Open the file with `sudo kibi /etc/net.conf`.
2. Write the `net0` line, for example
   `net0 = static 192.168.1.9/24 gateway 192.168.1.1 dns 192.168.1.1`.
3. Save and restart the machine with `sudo reboot`. `netd` reads the file
   only when it starts, and nothing restarts `netd` alone.
4. After the restart, check the result.

```sh
bootlog | grep netd
```

- `netd: net0 up, mac 52:54:00:12:34:56`: the card is up.
- `netd: net0 static 192.168.1.9/24 gateway 192.168.1.1 dns 192.168.1.1`:
  the fixed address applies.
- `netd: net0 lease 10.0.2.15/24 gateway 10.0.2.2 dns 10.0.2.3 (86400 s)`:
  DHCP answered. With `dhcp dns`, the `dns` part shows the line's servers.
- `netd: net0 fallback 192.168.1.9/24 … (no DHCP answer in 10 s)`: DHCP
  stayed silent and the written fallback applies.
- `netd: /etc/net.conf line 2: bad address; net0 uses DHCP`: the file was
  refused. Fix the named line.
- `netd: cannot read /etc/net.conf: …; net0 uses DHCP`: the file exists but
  could not be read.
- `netd: no network device`: the machine has no card, so `net0` does not
  exist.

A `net0` marked `down` logs `net0 up, mac …` and no address line.

> **Warning.** If `netd` refused the file, `net0` is on DHCP now, not on the
> address you wrote. Fix the line and restart again before you rely on the
> address.

## Change a setting through a configure grant

`netd` takes a `Configure` request only from two kinds of connection. It
never checks whether the sender is root.

- **A configure grant for `net0`.** `privd` hands one out for the action
  `net.configure net0`. The shipped policy allows it to the `admin` group
  with a password:

  ```text
  net.configure    group=admin  password=yes  remember=5m
  ```

  The admin box reads `<program> wants to change the network settings of
  net0`. In a text console session, an approval is remembered for 5 minutes
  for `net0` only. Each grant, remembered or not, starts the 5 minutes
  again. A graphical session asks every time. A grant for another name,
  such as `net1`, is made, but its requests are answered `NOT_FOUND`.
- **`/admin/net`,** the node that makes every grant. Only `privd`'s view
  keeps it. `init` holds it implicitly. Programs run with `sudo` do not get
  it, because their view is built from the session's list of paths.

A configure grant can set plain DHCP, set a fixed address with an optional
gateway and up to three DNS servers, or take `net0` down or up. It cannot
write `dhcp dns` or a fallback. For those, edit the file.

**No shipped program asks for a configure grant yet.** `net` and
`ifconfig` will in milestone 4. Until then only a program built for the
purpose can use this path, through `sumi_rt::privilege::request`.

### Whether a change lasts

Today, every change made through `Configure` lasts across restarts.

1. `netd` writes the new settings to `/etc/net.conf.new`, syncs it and
   renames it over `/etc/net.conf`.
2. Only after the file is saved does it change `net0`.
3. `netd` logs `netd: net0 reconfigured`, or `netd: net0 taken down` or
   `taken up`.
4. If the save fails, for example on a read-only pool, nothing changes. The
   request is answered `UNAVAILABLE`, `netd` logs
   `netd: cannot write /etc/net.conf: …; nothing changed`, and no
   `net.conf.new` is left behind.

A request that changes nothing writes nothing. Examples are DHCP when
`net0` already uses plain DHCP, or `Down` when it is down. When `netd`
rewrites the file, it drops every comment you wrote.

This will change. Ruling R2 in the
[networking design](../../superpowers/specs/2026-12-19-sumi-phase11-networking-design.md)
makes changes last only until the next restart, with `net save` writing
them to the file. That is milestone 4 and is not built.

## Restart the card's driver

Restart the driver when `net0` stops passing traffic. A driver restart keeps `net0`'s address
and every open connection. TCP sends again whatever was lost in between.

**Prerequisites.** An account in the `admin` group. The shipped policy line
is `devices.restart group=admin password=yes remember=5m`.

```sh
devctl list
devctl restart virtio-net
```

1. `devctl list` shows the driver `virtio-net` with its state and restart
   count. Anyone may run it.
2. `devctl restart virtio-net` asks `privd` for a one-time restart grant.
   Type your password in the admin box. The tool prints
   `restarted virtio-net`.
3. Check the log.

```sh
bootlog | grep netd
```

Expect `netd: driver gone; reopening /dev/net0` followed by
`netd: net0 up, mac …`. `netd` lends the new driver a fresh frame pool.
If the driver refuses the handshake, `netd` logs
`netd: net0: the driver refused; reopening /dev/net0` and tries again
after 1 second. The wait doubles with each refusal in a row, up to
32 seconds. Programs can read the count of driver restarts in `netd`'s
status, as `driver_restarts` for `net0`.

## When `netd` itself restarts

`init` restarts `netd` whenever it ends. This is a much bigger event than a
driver restart.

- Every socket on the machine is reset, loopback ones included. Programs
  see their connections fail.
- Every grant `netd` served dies with it. A listening service must exit
  and be started again, as described in [Listen grants](listen-grants.md).
- The new `netd` reads `/etc/net.conf` again and asks DHCP for a new lease.
- `dnsd` answers lookups `UNAVAILABLE` until it reconnects, and logs
  `dnsd: netd gone; opening /svc/net again`.

No shipped tool restarts `netd` on purpose. A crash or a full
restart of the machine does it.

## Roll back

```sh
sudo cp /etc/net.conf.before /etc/net.conf
sudo reboot
```

If the file was absent before, remove it with `sudo rm /etc/net.conf`
instead. `net0` then returns to plain DHCP. A missing `/etc/net.conf` is
always a safe state if DHCP is available on the network.

If you can no longer reach the machine over the network, use its console.
The file and the restart need no network.

## Evidence and limits

The parsing rules and the saved file are checked on the host by
`conf_parses_the_three_forms_and_refuses_the_rest`,
`dhcp_with_dns_servers_parses_and_round_trips` and
`conf_text_round_trips_and_saves` in `user-std/netd/src/tests.rs`. The
configure path is checked by `configure_grant_is_for_its_interface`,
`configure_applies_and_writes_the_file` and `failed_save_changes_nothing`
in `user-std/netd/src/sockets.rs`, and `net0_marked_down_starts_down` in
`user-std/netd/src/iface.rs`. The `privd` actions are checked by
`net_actions_parse_and_word` and `remembered_approvals_name_their_target`
in `user-std/privd/src/tests.rs`.

The guest boots check DHCP, a `dhcp dns` line and a driver restart
during a transfer. They do not check `Configure` through a grant, or the
file saved on Kura. Those are checked only by reading the code, as
recorded under NET5 and NET7 in the
[invariants](../../invariants.md#18-network-phase-11). The commands on this
page were not run for this revision.

## Related

- [Listen grants](listen-grants.md)
- [How names are resolved](name-resolution.md)
- [Networking overview](../../subsystems/networking/README.md)
