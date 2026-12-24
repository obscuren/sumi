---
title: How the network gets its settings
description: Read and change net0's address and DNS servers, keep the change, and restart the card's driver safely.
audience: administration
subsystem: networking
topic: network-settings
status: current
verified_at: "461c0b692a72fb7d5ca3bdb659723908851fe00f"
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
  - user-std/tools/src/net/
  - user-std/sumi-http/src/host_port.rs
  - user-std/tools/src/bin/net.rs
  - user-std/tools/src/bin/ifconfig.rs
  - user-std/privd/src/lib.rs
  - user-std/privd/src/tests.rs
  - crates/sumi-proto/src/net.rs
  - crates/sumi-proto/src/privilege.rs
  - crates/sumi-config/src/lib.rs
  - crates/sumi-config/src/session_view.rs
  - user/conf/policy.conf
  - user/conf/services-system.conf
  - user/conf/drivers.conf
  - user/conf/drivers-arm.conf
  - user-std/tools/src/bin/devctl.rs
---

# How the network gets its settings

The machine has the wrong address, the wrong DNS server or no network at
all. This page explains where `net0`, the network card's interface, gets
its settings. It shows how to change them, with what authority, and how to
keep a change past a restart. It also covers restarting the card's driver
without losing connections.

Two programs share the work. `virtio-net` is the card's driver, which
`devd` starts. `netd` is the network service. It holds the card, runs the
TCP/IP stack and gives `net0` its address. The second interface, `lo`, is
loopback at 127.0.0.1 and cannot be changed.

There are two ways to change a setting.

- **The commands `net` and `ifconfig`** change the running system at once.
  The change is gone after a restart unless you run `net save`.
- **The file `/etc/net.conf`** holds what the machine starts with. `netd`
  reads it when it starts, and at no other time.

## What happens at boot

`init` starts `netd` after `kurafsd` and `accountd` and before `privd`.
`netd` then does the following.

1. It reads `/etc/net.conf` once. With no file, or no `net0` line, `net0`
   uses DHCP. A file with any bad line is refused whole. `netd` logs the
   line number and runs `net0` on plain DHCP.
2. It opens `/dev/net0`, the driver's node, waiting up to 2 seconds. On a
   machine with no card it logs `netd: no network device` and serves `lo`
   alone. The QEMU machines have a card, on x86 and on ARM.
3. It brings `net0` up and logs `netd: net0 up, mac <mac>`. It then applies
   the setting: a fixed address at once, or DHCP.
4. On DHCP it logs each lease as
   `netd: net0 lease 10.0.2.15/24 gateway 10.0.2.2 dns 10.0.2.3 (86400 s)`.
   If a fallback is written and DHCP has not answered for 10 seconds, the
   fallback address applies. A later lease replaces it.

A system built from this repository ships no `/etc/net.conf`, so a new
machine uses DHCP.

## See what runs now

```sh
net
```

The last line, `settings:`, compares the running settings with the file.
`same as /etc/net.conf` is what you want to see before a restart. If it says
that the file was refused or could not be read, the whole file is ignored:
[recover from it](#recover-from-a-refused-file). That line stays until `netd`
starts again, even after `net static` has given `net0` other settings. All the
values are in
[Network commands](../../reference/networking/network-commands.md#summary),
with the rest of the output.

An address that came from the file's `fallback` shows as `static`. The
system log tells it from a fixed one: `bootlog | grep netd`, on a console, has a line
`netd: net0 fallback …`.

## Before you change anything

**Prerequisites.** An account in the `admin` group, and a terminal or a
console session. `net` and `ifconfig` ask for your own password in the
admin box. `/etc` belongs to root, so you edit the file with `sudo`, which
asks in the same way.

**Who is affected.** Every program on the machine uses `net0`. A wrong
address cuts off every connection to and from other machines, including any
remote session. Loopback keeps working.

**Risks.** A refused file falls back to plain DHCP, which may give a
different address from the one you wrote, or none. A fixed address that
another machine already uses causes conflicts on the network.

**Check the starting state.** Save a copy first so that you can go back
exactly.

```sh
net
cat /etc/net.conf
sudo cp /etc/net.conf /etc/net.conf.before
```

If `/etc/net.conf` is missing, skip the copy and note that it was absent.

**When to stop.** Stop if `net` shows no `net0`. There is no card to
configure, or its driver has not started. Also stop if you reach this machine
only over the network and have no console to fall back on.

## Change a setting with `net`

Try the change first. Save it once it works.

1. Make the change. Type your password in the admin box.

   ```sh
   net static net0 192.168.1.9/24 gateway 192.168.1.1 dns 192.168.1.1
   ```

2. Check that `net` now shows the new address, and that the gateway answers.

   ```sh
   ping -c 3 192.168.1.1
   ```

3. Keep it.

   ```sh
   net save
   ```

   The `settings` line now says `same as /etc/net.conf`, and the log has
   `netd: settings saved to /etc/net.conf`.

If step 2 fails, do not save. Restart the machine to go back, or run
`net dhcp net0`.

| Command | Effect |
| --- | --- |
| `net dhcp net0` | Take the address, gateway and DNS servers from DHCP. Does nothing when `net0` is already on plain DHCP. |
| `net static net0 ADDR/N [gateway G] [dns D...]` | Set a fixed address. |
| `net down net0`, `net up net0` | Take the interface down, or bring it up with the setting it had. |
| `net renew net0` | Ask DHCP for a new lease now. |
| `net save` | Write the running settings to `/etc/net.conf`. |
| `ifconfig net0 inet ADDR/N` | Change the address and keep the gateway and DNS servers. |

Some effects are easy to miss.

- **`net dhcp` drops DNS servers set by hand.** That holds for servers from
  `net static` and for a `dhcp dns` line in the file. No command can set
  servers beside DHCP. If the file has such a line and you want it back,
  restart without saving. A fallback written beside DHCP stays.
- **`ifconfig … inet` keeps what the interface has now.** It refuses if the
  old gateway is not on the new network. Use `net static` with a new
  gateway then.
- **`net save` drops the file's comments.** It writes the running settings
  from scratch, under a heading of its own.
- **Without `gateway`,** only machines on the same network can be reached.

The mask can be written in either form in `ifconfig`:
`ifconfig net0 inet 192.168.1.9 netmask 255.255.255.0`, or with
`0xffffff00`.

### How long a change lasts

A change that was not saved is lost when the machine restarts. It is also
lost when `netd` alone restarts, for example after a crash, because the new
`netd` starts from the file. This is ruling R2 in the
[networking design](../../superpowers/specs/2026-12-19-sumi-phase11-networking-design.md).

`net save` writes `/etc/net.conf.new`, syncs it and renames it over the old
file. If that fails, for example on a read-only pool, the old file stands and
the running settings keep working. `net` says
`/etc/net.conf was not saved: …`, and `netd` logs
`netd: settings not saved to /etc/net.conf: …`.

**`net save` refuses while the file was refused.** If `netd` found a bad
line, or could not read the file, saving would overwrite what somebody
wrote. `net` does not ask for a password then. It says one of these.

```text
net: /etc/net.conf was refused at boot (line 2); fix the file first
net: /etc/net.conf could not be read at boot; fix the file first
```

Other changes still work. See
[Recover from a refused file](#recover-from-a-refused-file).

## Change a setting by editing the file

Use the file for what no command can write: `dhcp dns`, a fallback and
`answer_ping`.

1. Open the file with `sudo kibi /etc/net.conf`.
2. Write the lines you need. Each interface has one line, and a `#` starts a
   comment.

   ```text
   net0 = dhcp
   net0 = static 10.0.2.15/24 gateway 10.0.2.2 dns 10.0.2.3
   net0 = dhcp dns 10.0.2.3
   net0 = dhcp fallback static 192.168.1.9/24 gateway 192.168.1.1
   net0 = down static 10.0.2.15/24
   answer_ping = no
   ```

   These are examples. A file may have only one line for `net0`.
3. Save and restart the machine with `sudo reboot`.
4. After the restart, run `net` and check the `settings` line.

- `dhcp` takes the address, gateway and DNS servers from DHCP.
- `static` sets a fixed address. `gateway` and `dns` are optional.
- `dhcp dns` takes the address and gateway from DHCP and the DNS servers
  from the line, even before a lease and in place of any a lease offers.
- `dhcp fallback static` uses DHCP, then the fixed address if DHCP stays
  silent for 10 seconds. The fallback may name its own `dns` servers.
- `down` before any setting starts `net0` with no address, no route and
  no DHCP. The setting is kept for when `net0` is brought up.
- `answer_ping = no` stops the machine from answering pings, on `lo` too.
  Without the line it answers. `net save` keeps the line.

> **Warning.** One bad line refuses the whole file. `net0` is then on DHCP,
> not on the address you wrote, and `answer_ping` and `down` are ignored
> too. Check with `net` before you rely on the settings.

The rules, in short. The [file's reference](../../reference/networking/net-conf.md)
has all of them.

- An address has four decimal parts with no leading zero. `010.0.2.15`
  refuses the file, and so does `/024`. Some systems read such numbers as
  octal.
- An address or gateway must be a host's address. A DNS server may also be
  on loopback, such as a local test server at 127.0.0.1.
- `gateway` comes before `dns`, and `dns` takes one to three addresses.
- **The gateway must be another machine on the address's own network.**
  With a /32 address no gateway is possible.

### Example: a gateway on the wrong network

```text
net0 = static 192.168.1.9/24 gateway 192.168.2.1
```

192.168.2.1 is not in 192.168.1.0/24, so `net0` could never reach it. The
file is refused at the next start.

```text
netd: /etc/net.conf line 1: the gateway is not another machine on the interface's network; net0 uses DHCP
```

If a DHCP server answers, the machine gets that server's address and not
192.168.1.9. **On a network without DHCP the machine gets no address at
all.** [Recover from a refused file](#recover-from-a-refused-file) says what
to do.

Earlier versions accepted such a file and only the gateway did not work.
Check the file before you update a machine that you reach over the network.

## Read the log

`bootlog | grep netd` shows what `netd` did. It works on a console, and not in a terminal
window of the desktop.

| Line | Meaning |
| --- | --- |
| `netd: net0 up, mac 52:54:00:12:34:56` | The card is up. |
| `netd: net0 static 192.168.1.9/24 gateway 192.168.1.1 dns 192.168.1.1` | A fixed address applies. |
| `netd: net0 lease 10.0.2.15/24 gateway 10.0.2.2 dns 10.0.2.3 (86400 s)` | DHCP answered. With `dhcp dns`, the `dns` part shows the line's servers. |
| `netd: net0 lease: gateway 10.0.3.1 not used: not on the network of 10.0.2.15/24` | The DHCP server named a gateway that `net0` cannot reach. The address applies without it, so `net` shows no gateway, and only the address's own network can be reached. The `lease` line after this one names no gateway either. Correct the DHCP server or set a fixed address. |
| `netd: net0 lease: DNS server … ignored` | The lease named a server that breaks the address rules. |
| `netd: net0 lease … ignored: …` | The lease's own address breaks the rules. |
| `netd: net0 fallback 192.168.1.9/24 … (no DHCP answer in 10 s)` | The written fallback applies. |
| `netd: net0 reconfigured`, `taken down`, `taken up`, `renewing its DHCP lease` | A change through `net` or `ifconfig`. |
| `netd: /etc/net.conf line 2: bad address; net0 uses DHCP` | The file was refused. |
| `netd: cannot read /etc/net.conf: …; net0 uses DHCP` | The file exists but could not be read. |
| `netd: no network device` | The machine has no card, so `net0` does not exist. |

A `net0` marked `down` logs `net0 up, mac …` and no address line.

How name lookups use the DNS servers is explained in
[How names are resolved](name-resolution.md).

## Who may change settings

`netd` takes a change only from two kinds of connection. It never checks
whether the sender is root.

- **A configure grant for `net0`.** `privd` hands one out for the action
  `net.configure net0`. `net` and `ifconfig` ask for it. The shipped policy
  allows it to the `admin` group with a password:

  ```text
  net.configure    group=admin  password=yes  remember=5m
  ```

  The admin box reads `<program> wants to change the network settings of
  net0`. In a text console session, an approval is remembered for 5 minutes
  for `net0` only. Each grant, remembered or not, starts the 5 minutes
  again. A graphical session asks every time.
- **`/admin/net`,** the node that makes every grant. Only `privd`'s view
  keeps it. `init` holds it implicitly. Programs run with `sudo` do not get
  it, because their view is built from the session's list of paths.

`net save` and `net renew` need the same grant. In a text console session one
approval therefore covers a change and its save. In a graphical session you
type your password for each. To stop everybody, remove the policy line. To ask every
time, write `remember=0`. The policy is part of the system image, built from
`user/conf/policy.conf`.

Under Fude's `only net`, a program has the network but cannot ask `privd`,
so it cannot change a setting.

## Restart the card's driver

Restart the driver when `net0` stops passing traffic. A driver restart keeps
`net0`'s address and every open connection. TCP sends again whatever was
lost in between.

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
3. Run `net`. The third line's `driver restarts` has grown by one, and
   `net0` is up with its address.

The log shows `netd: driver gone; reopening /dev/net0` followed by
`netd: net0 up, mac …`. `netd` lends the new driver a fresh frame pool.
If the driver refuses the handshake, `netd` logs
`netd: net0: the driver refused; reopening /dev/net0` and tries again
after 1 second. The wait doubles with each refusal in a row, up to
32 seconds.

## When `netd` itself restarts

`init` restarts `netd` whenever it ends. This is a much bigger event than a
driver restart.

- Every socket on the machine is reset, loopback ones included. Programs
  see their connections fail.
- Changes that were not saved are gone. The new `netd` reads
  `/etc/net.conf` again and asks DHCP for a new lease.
- Every grant `netd` served dies with it. A listening service must exit
  and be started again, as described in [Listen grants](listen-grants.md).
- `dnsd` answers lookups `UNAVAILABLE` until it reconnects, and logs
  `dnsd: netd gone; opening /svc/net again`.

No command restarts a working `netd` on purpose. On a machine whose card
was not there when `netd` started, `net up net0` makes `netd` start again, to
look for it.

## Roll back

A change that was not saved goes away with a restart. To undo a saved one,
put the copy back.

```sh
sudo cp /etc/net.conf.before /etc/net.conf
sudo reboot
```

If the file was absent before, remove it with `sudo rm /etc/net.conf`
instead. `net0` then returns to plain DHCP. A missing `/etc/net.conf` is
always a safe state if DHCP is available on the network.

If you can no longer reach the machine over the network, use its console.
The commands, the file and the restart need no network.

### Recover from a refused file

`net0` starts on plain DHCP, whatever the file says, until `netd` reads a good
file at a start.

1. Log in at the machine itself, on a console or the desktop.
2. If the machine needs a working network before you can go on, set one for
   now, with an address and a gateway that fit your network. This does not
   touch the file.

   ```sh
   net static net0 192.168.1.9/24 gateway 192.168.1.1 dns 192.168.1.1
   ```

3. Find out what is wrong. Do this on a console.

   ```sh
   bootlog | grep net.conf
   ```

   `netd: /etc/net.conf line 2: …` names the bad line and the reason.
   `netd: cannot read /etc/net.conf: …` gives the error.
4. For a bad line, open the file and correct it.

   ```sh
   sudo kibi /etc/net.conf
   ```

   For a file that cannot be read, put your copy back.

   ```sh
   sudo cp /etc/net.conf.before /etc/net.conf
   ```

   Without a copy, remove the file to start on DHCP.

   ```sh
   sudo rm /etc/net.conf
   ```

5. Restart with `sudo reboot`. `netd` reads the file only when it starts.
6. Run `net`. The `settings` line must say `same as /etc/net.conf`, or
   `no /etc/net.conf; defaults` if you removed the file. If it names a line
   again, that is the next bad one: go back to step 4.

## Evidence and limits

The parsing rules are checked on the host in `user-std/netd/src/tests.rs`,
among others by `conf_parses_the_three_forms_and_refuses_the_rest`,
`leading_zero_refuses_the_file`, `answer_ping_parses`,
`gateway_must_be_another_machine_on_the_network` and
`file_with_an_unreachable_gateway_is_kept`. That a change does not write the
file, and what saving does, is checked in `user-std/netd/src/sockets.rs` by
`configure_does_not_write_the_file`, `save_writes_the_running_settings`,
`save_refused_after_a_refused_file`, `save_failure_leaves_running_settings`,
`configure_dhcp_drops_the_lines_servers` and `renew_on_static_is_invalid`.
The `privd` actions are checked by `net_actions_parse_and_word` and
`remembered_approvals_name_their_target` in `user-std/privd/src/tests.rs`.

The login boots of 22 December 2026, on x86 and aarch64, took `net0` down,
saved, brought it up, saved again and renewed the lease, each through the
admin box, and restarted the driver during a transfer. See NET5 and NET7 in
the [invariants](../../invariants.md#18-network-phase-11). Later boots
of that day, on both, also ran `net static` without a gateway, and then
`net dhcp`, which brought a lease back. No guest has
yet run a file refused for its gateway, a save that fails or
`answer_ping = no`. Host tests cover those. The commands on this page were not
typed as written here.

## Related

- [Network commands](../../reference/networking/network-commands.md)
- [Listen grants](listen-grants.md)
- [How names are resolved](name-resolution.md)
- [Networking overview](../../subsystems/networking/README.md)
