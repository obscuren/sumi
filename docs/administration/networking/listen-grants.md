---
title: Decide who may listen on the network
description: How listen grants let a service or a person accept connections from other machines.
audience: administration
subsystem: networking
topic: listen-grants
status: current
verified_at: "461c0b692a72fb7d5ca3bdb659723908851fe00f"
order: 30
sources:
  - user-std/netd/src/access.rs
  - user-std/netd/src/conns.rs
  - user-std/netd/src/sockets.rs
  - user-std/netd/src/tests.rs
  - user-std/privd/src/lib.rs
  - user-std/privd/src/program.rs
  - user-std/privd/src/tests.rs
  - crates/sumi-policy/src/lib.rs
  - crates/sumi-policy/src/tests.rs
  - crates/sumi-proto/src/privilege.rs
  - crates/sumi-config/src/lib.rs
  - crates/sumi-config/src/tests.rs
  - crates/sumi-supervise/src/net_listen.rs
  - crates/sumi-supervise/src/lib.rs
  - user/sumi-rt/src/supervise.rs
  - crates/sumi-net/src/lib.rs
  - third_party/rust-std-sumi/files/std/src/sys/pal/sumi/net.rs
  - third_party/rust-std-sumi/files/std/src/sys/pal/sumi/startup.rs
  - third_party/rust-std-sumi/files/std/src/os/sumi/net.rs
  - crates/sumi-net/src/tests.rs
  - user/conf/policy.conf
  - user/conf/services-system.conf
  - user/testconf/login-system.conf
  - user/testprogs/src/bin/netcheck.rs
  - user-std/stdnet/src/main.rs
  - user-std/tools/src/nc.rs
  - user-std/tools/src/bin/nc.rs
  - user-std/tools/src/bin/net.rs
---

# Decide who may listen on the network

A program that only connects out needs no permission. A program that waits
for other machines to connect to it does. On Sumi that permission is a
*listen grant*: a handle that lets one app listen on one protocol and port.
This page explains who may listen where and how a service or a person gets
a grant. It also covers what happens to listening services when the network
service, `netd`, restarts.

An *app* here is the group of processes that `netd` counts together, such
as one service or one login session. `netd` never looks at user IDs. Root
gets no exception.

## Who may listen where

| Bind to | Needs |
| --- | --- |
| A loopback address, 127.0.0.0/8, any port | Nothing. Only programs on this machine can reach it. |
| `net0`'s address or 0.0.0.0, a fixed port | A listen grant for exactly that protocol and port. |
| `net0`'s address or 0.0.0.0, TCP port 0 | Always refused: no grant can name port 0. |
| `net0`'s address or 0.0.0.0, UDP port 0 | Nothing. Only peers it has sent to reach it. |
| Any other address | Always refused as invalid, grant or not. |

A bind outside loopback without a matching grant is refused with
`ACCESS_DENIED`. It is never quietly narrowed to loopback, so the program
learns at once why outsiders cannot reach it. A listener on 0.0.0.0 listens
on both `lo` and `net0` under the one grant.

A grant works only for the app it was made for. Handed to another app, it
opens nothing. The grant is not used up. Its holder can bind again with it,
for example to restart a listener, until it closes the grant. A listener
keeps what its grant allowed for as long as the listener lives, even if the
grant is closed, but not past a `netd` restart.

`netd` counts at most 16 grants per app at once. Past that, a new grant is
refused as `BUSY`.

Only `netd` makes grants, through its administration node `/admin/net`.
Two programs can reach that node. `init` asks for the grants of configured
services. `privd` asks for people's grants. `sumi-config` refuses any
configuration in which another view keeps `/admin/net`.

## Give a service a grant

A service gets its grants from its configuration, never by asking at run
time. Add a `net_listen` key to its `[service]` section. This section is
from the login test configuration, `user/testconf/login-system.conf`:

```text
[service netcheck]
parent = init
program = /boot/bin/netcheck
restart = never
ns = /boot /svc/net
net_listen = tcp:7070
```

**Rules.** `sumi-config` checks these when the configuration is read and
refuses the line otherwise.

- Items are `tcp:PORT` or `udp:PORT`, separated by spaces, in one key.
  The port is decimal, 1 to 65535, with no leading zero. `tcp:022` is
  refused, not read as 22.
- At most 8 items, and none twice.
- The service must be a direct child of `init`. A service below a
  supervisor is refused at the `net_listen` line.
- `netd` must be an earlier direct child of `init` that publishes
  `/admin/net`.
- The rescue stage takes no `net_listen`.

**What `init` does.** Before each start of the service, `init` asks `netd`
for one grant per item, made for the service's new app. It passes them as
start handles named `net_listen`, `net_listen:1` and so on, in the order
the key lists them. It waits at most 10 seconds for all of them. If any
grant is refused, `netd` is gone, or the time runs out, the start fails
before the service runs. The service's restart policy then applies. So a
listening service never runs without its ports.

Every start asks again, so a restarted service always gets fresh grants.

**What the program must do.** Nothing, if it uses Rust's `std::net`: its
ordinary `bind` finds the grant for the port by itself. So a server written for
another system can run as a service here. Other programs take the start handle
and show it when they bind. See
[Use the network with std::net](../../developers/networking/std-net.md#listen-where-other-machines-can-reach-you).

> **Note.** The shipped service configuration is part of the system image.
> It is built from `user/conf/services.conf` and
> `user/conf/services-system.conf` in the repository. Adding `net_listen` to
> a service means changing that source and building a new image. No shipped
> service listens outside loopback today. Only the test services `netcheck`
> and `stdnet` use the key.

## Give a person a grant

A person's program asks `privd` for the action `net.listen` with a target
of `tcp:PORT` or `udp:PORT`. The shipped policy line is:

```text
net.listen       group=admin  password=yes  remember=5m
```

1. `privd` checks the policy. Only members of the `admin` group match, and
   their group membership is checked again at each request.
2. `privd` shows the admin box on the requester's screen:
   `<program> wants to allow listening on tcp port 8080`. The person types
   their own password.
3. `privd` asks `netd` for the grant, made for the requester's app, which
   is the login session. It hands the grant to the program.

**Remembered approvals.** In a text console session, an approval is
remembered for 5 minutes for that user in that session. It covers only the
exact protocol and port the box named. `tcp:8080` does not cover `tcp:8081`
or `udp:8080` (ruling R4). Each grant, remembered or not, starts the
5 minutes again. A graphical session asks every time.

**Targets that are refused before any box.** A protocol other than `tcp`
or `udp`, port 0, a port over 65535, and a port with a sign, a space or a
leading zero.

**`nc -l` is the shipped tool that asks.** `nc -l 8080` listens on every
address and asks for `net.listen tcp:8080`. `nc -l -u 8080` asks for
`udp:8080`. `nc -l 127.0.0.1 8080` asks for nothing. `nc` shows its grant
once, to listen, and gives it back at once. It takes one connection and ends.
Another program asks through `sumi_rt::privilege::request`. With `std::net` it
then calls `bind_with_grant`.

| `nc: listen on 0.0.0.0 port 8080 (tcp) failed: …` | Why |
| --- | --- |
| `cancelled` | The person pressed Esc. |
| `not allowed` | The policy refused, or the password was wrong. |
| `this program may not ask for a listen grant` | The program cannot reach `privd`, as under Fude's `only`. No box is shown. |
| `Address already in use` | Another socket has the port, or `netd` has no room for another socket. |
| `No buffer space available` | `netd` has no room to listen now. Try again later. |

**Fude's `only net`** gives a program the network without the way to ask.
Such a program can connect out and listen on loopback, and nothing else can
reach it.

**To narrow or widen who may listen,** change the `net.listen` line in the
privilege policy, `/boot/etc/policy.conf`, built from
`user/conf/policy.conf`. For example, `remember=0` asks every time. A
policy with no `net.listen` line refuses every person's request. Service
grants from `init` do not pass through the policy.

## When `netd` restarts

`init` restarts `netd` whenever it ends. Every grant is a channel that
`netd` serves, so every grant dies with it. So does every listener, and the
new `netd` knows neither. Nothing grants a running service again.

Ruling R6 therefore requires a listening service to exit with a nonzero
code when its grant's other end closes. `init` then restarts it under its
restart policy, and the new start asks for fresh grants.

| Service's `restart` | After `netd` restarts |
| --- | --- |
| `always` or `on-crash` (default) | It exits, and `init` starts it with fresh grants. |
| `never` | The service exits and stays stopped until the machine restarts. |

The usual restart budget applies. By default, more than 5 restarts within
60 seconds (`max_restarts`, `window_s`) and `init` gives up on the service.
If `netd` is still starting when `init` restarts the service, the grant
request waits up to 10 seconds. A start that fails is handled by the same
restart policy.

The exit is each service's own duty. In a program on `std::net`, `accept` and
every call on a UDP socket then fail with `NetworkDown`, every time: that is the
sign to exit. A program on `sumi-net` has the check `sumi_net::grant_gone`. A
service that ignores the sign keeps running without its listeners. `init`
restarting the services that depend on a restarted one is a later design
discussion.

A person's grants die too. The program must ask `privd` again, which shows
the box again unless the approval is still remembered.

## Check a listening service

A service is an app of its own, so its sockets are not in your
`net sockets`. List every program's instead. This asks for your password,
through the action `net.sockets`.

```sh
net sockets -a
```

```text
12  tcp  0.0.0.0:7070  listen
```

The first number is the app. The list does not name the program. `net sockets`
and `net grants` without `-a` show what your own login session holds. A
grant that `nc` has already given back is not in `net grants`.

For a service that did not start, read the log. Do this on a console, because a terminal
window of the desktop cannot read it.

```sh
bootlog | grep <service>
```

A start that failed because of its grants is logged by `init` with the
service's name. A refused grant reads
`netcheck: no listen grant for tcp:7070: …`, and a `netd` that cannot be
reached reads `netcheck: cannot open /admin/net for its listen grants: …`.

## Evidence and limits

The binding rules are checked on the host by
`bind_needs_a_grant_outside_loopback` in `user-std/netd/src/tests.rs` and
by `grant_is_reused_after_its_socket_closes`, `listener_outlives_its_grant`
and `grants_are_capped_per_app` and `grants_lists_own_app_only` in
`user-std/netd/src/sockets.rs`. The
configuration rules are checked by `net_listen_parses`,
`net_listen_only_below_init`, `admin_net_kept_only_by_privd` and
`rescue_stage_refuses_net_listen` in `crates/sumi-config/src/tests.rs`.
`init`'s requests are checked by `one_grant_request_per_port_in_order` and
`a_refused_or_absent_grant_fails_the_start` in
`crates/sumi-supervise/src/net_listen.rs`. Remembered approvals are checked
by `remembered_approvals_name_their_target` in
`user-std/privd/src/tests.rs`, and the R6 helper by
`grant_gone_after_peer_closed` in `crates/sumi-net/src/tests.rs`.

In the x86 login boot of 21 December 2026, `netcheck` was refused a bind on
0.0.0.0 without a grant. It then listened on 0.0.0.0:7070 with the grant
`init` asked for, and its grant still stood once it listened. That boot did
not restart `netd`.

In the `fude-net` boots of 22 December 2026, on x86 and aarch64, `nc -l`
asked `privd`. Cancelled, it listened on nothing. Granted, it listened on
0.0.0.0:7001, and a second `nc` reached it over loopback. Under `only net`
it was refused without a box. No guest has reached a listener granted by
`privd` from outside the machine. The login boots of that day ran
`net sockets -a` through the admin box. In milestone 5's login boots
(`4ad9f760`), on both architectures, `stdnet` listened on 0.0.0.0:7072 with
an ordinary `std::net` `bind`, which found the grant `init` had asked for. It
was refused port 7073, for which it has none. See NET4 and NET5 in the
[invariants](../../invariants.md#18-network-phase-11). The commands on this
page were not run for this revision.

## Related

- [Network commands](../../reference/networking/network-commands.md#nc)
- [How the network gets its settings](network-settings.md)
- [Use the network with std::net](../../developers/networking/std-net.md)
- [Networking overview](../../subsystems/networking/README.md)
