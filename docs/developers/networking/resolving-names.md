---
title: Resolving names
description: Look up IPv4 addresses with sumi_net::resolve and handle each failure.
audience: developers
subsystem: networking
topic: resolving-names
status: draft
order: 20
sources:
  - crates/sumi-net/src/lib.rs
  - crates/sumi-net/src/tests.rs
  - crates/sumi-net/Cargo.toml
  - crates/sumi-proto/src/dns.rs
  - user/testprogs/src/bin/dnscheck.rs
  - user/testprogs/src/bin/netcheck.rs
  - user/testprogs/Cargo.toml
  - user-std/dnsd/src/limits.rs
  - user-std/dnsd/src/resolver.rs
  - crates/sumi-config/src/session_view.rs
  - user/init/src/graphical.rs
  - docs/invariants.md
---

# Resolving names

Your program has a name such as `build.lan` and needs an address to connect
to. On Sumi you ask the name service, `dnsd`, through one call in the
`sumi-net` client crate. This page shows that call, what each error means and
the limits that apply. It ends with a related rule for services that listen
with a grant.

> **Note.** `sumi-net` is an **internal client crate**, not a supported SDK.
> Programs inside this repository use it, as do the system tools and `dnsd`.
> Its interface may change without notice. The supported interface will be
> `std::net` (`ToSocketAddrs`, `lookup_host`) in phase 11 milestone 5, which
> will use the same service underneath. Application projects created with
> `cargo sumi new` do not depend on `sumi-net`.

## Requirements

- A program built in this repository for the Sumi target, with `sumi-net`,
  `sumi-proto` and `sumi-rt` as path dependencies. The example below follows
  the layout of `user/testprogs`.
- A view that keeps `/svc/dns`. Console sessions keep it, and so does the
  graphical session's application view. The desktop terminal (`appd`) does
  not yet: it gets `/svc/net` and `/svc/dns` with ruling R8, in milestone 4.
  A service lists it in its `ns` line
  in the service configuration, for example `ns = /boot /svc/net /svc/dns`.
- No grant or capability. Any program whose view keeps `/svc/dns` may ask.

## The call

```rust
pub fn resolve<K: Kernel>(
    k: K,
    view: Handle,
    name: &str,
    deadline_ns: u64,
) -> Result<sumi_proto::dns::Resolved, NetError>
```

- `k` is the kernel interface. On Sumi use `sumi_net::Sys`.
- `view` is your view's root connection, the `ns` handle your program was
  started with. `resolve` only borrows it.
- `name` is the name to look up.
- `deadline_ns` is an absolute time on the system clock, as returned by
  `sumi_rt::deadline_after`.

Each call opens `/svc/dns`, sends one request and closes the connection. The
time left until your deadline goes to `dnsd` as the request's timeout, rounded
up to whole milliseconds and capped at 30 seconds.

On success, `Resolved` holds `addrs`, a list of 1 to 16 IPv4 addresses as
`[u8; 4]`, and `ttl_s`, the seconds you may keep them.

## Example

This program looks up one name and logs the first address. It uses the same
calls as `user/testprogs/src/bin/dnscheck.rs`, which runs in the login test
boot.

```rust
#![no_std]
#![no_main]

extern crate alloc;

use sumi_net::{NetError, Sys, resolve};
use sumi_rt::{bootstrap, deadline_after, debug_format};

const SECOND: u64 = 1_000_000_000;

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let Some(log) = boot.take("debug_log") else {
        return 2;
    };
    let Some(view) = boot.take("ns") else {
        let _ = debug_format(log, format_args!("lookup: no ns handle"));
        return 2;
    };
    match resolve(Sys, view, "build.lan", deadline_after(15 * SECOND)) {
        Ok(found) => {
            let [a, b, c, d] = found.addrs[0];
            let _ = debug_format(
                log,
                format_args!("lookup: build.lan is {a}.{b}.{c}.{d} for {} s", found.ttl_s),
            );
            0
        }
        Err(NetError::NotFound) => {
            let _ = debug_format(log, format_args!("lookup: build.lan has no address"));
            1
        }
        Err(e) => {
            let _ = debug_format(log, format_args!("lookup: build.lan failed: {e:?}"));
            1
        }
    }
}
```

Add it as a `[[bin]]` in `user/testprogs/Cargo.toml`, give it a service
section whose `ns` keeps `/svc/dns`, and look for its line in the boot log.
If `/etc/hosts` contains `192.168.1.20 build.lan`, the expected line is
`lookup: build.lan is 192.168.1.20 for 5 s`. Answers from `/etc/hosts` always
carry a TTL of 5 seconds.

## Handle each failure

| Error | Meaning | What to do |
| --- | --- | --- |
| `NetError::NotFound` | The name has no IPv4 address. `dnsd` remembers this for 30 seconds. | Report it. Retrying sooner gets the same answer. |
| `NetError::TimedOut` | `dnsd` asked every server and none gave a usable answer in time. | Report it, or retry later. |
| `NetError::Unreachable` | `dnsd` knows no DNS server, `netd` is gone, `dnsd` is gone, or your view does not keep `/svc/dns`. | Early in boot the server list may still be empty. Retry a few times with a pause, as `dnscheck` does for 20 seconds. |
| `NetError::Busy` | Your app already has 8 lookups waiting, or all apps together have 32. | Wait for one of your lookups to finish. Do not retry in a tight loop. |
| `NetError::Invalid` | The name breaks the name rules: over 253 bytes, an empty label or a label over 63 bytes, or a character other than a letter, digit, `-` or `_`. | Fix the name. Retrying cannot help. |
| `NetError::Deadline` | Your deadline passed before `dnsd` answered, or had already passed when you called. Nothing is asked in the second case. | Use a longer deadline. |

`TimedOut` is `dnsd`'s verdict and `Deadline` is your own wait. They differ so
that you can tell a slow network from a deadline you set too short.

## Limits

- **Timeout.** `dnsd` waits at most 30 seconds for a request. A timeout of 0
  in the raw protocol means 12 seconds, but `resolve` never sends 0. Without
  a shorter timeout, a lookup ends within 12 seconds: up to three servers,
  2 seconds each, tried twice.
- **Outstanding lookups.** At most 8 per app and 32 in total. Apps are told
  apart by the kernel's stamp on each message, never by user ID.
- **Answers.** At most 16 addresses. IPv4 only. There is no reverse lookup.
- **Caching.** `dnsd` caches answers. `resolve` does not, so each call is a
  request to `dnsd`. Keep an answer no longer than its `ttl_s`.
- **Threads.** A call blocks the calling thread until it returns.

## A listening service must exit when its grant dies

This rule concerns sockets rather than names. It is here until the sockets
page exists, because `grant_gone` arrived in the same milestone.

A service that listens outside loopback holds a listen grant, a channel that
`netd` serves. When `netd` restarts, the grant and every listener it allowed
die with it, and the new `netd` knows neither. After that, accepting on the
old listener fails with `NetError::Reset`. Ruling R6 requires such a service
to exit with a nonzero code, so that `init`'s restart policy (`on-crash` or
`always`) starts it again with fresh grants.

```rust
pub fn grant_gone<K: Kernel>(k: &K, grant: Handle) -> bool
```

`grant_gone` returns `true` once the grant's other end is closed. It never
waits. A service adds each grant handle to its port with `SIG_PEER_CLOSED`
and, when the signal fires or `grant_gone(&Sys, grant)` says so, exits
nonzero. Any other answer, including a handle that cannot be waited on, is
`false`. The `netcheck` test program checks `!grant_gone` after it listens
with its `net_listen` start handle. No shipped service listens yet.

## Evidence and limits of this page

The behavior above is checked on the host by `resolve_maps_statuses`,
`resolve_when_dnsd_closes_mid_call_is_unreachable`,
`resolve_leaks_nothing_when_the_open_or_call_fails`,
`grant_gone_after_peer_closed` and `accept_after_netd_gone_is_reset` in
`crates/sumi-net/src/tests.rs`. In the guest, `dnscheck` resolved through
`resolve` in the login boot of 21 December 2026, as recorded under NET9 in
the [invariants](../../invariants.md#18-network-phase-11). The example on
this page was not itself built or run.

**Further reading:** [How names are resolved](../../administration/networking/name-resolution.md)
for the sources `dnsd` consults, and [`dnsd`: trusting no reply](../../internals/networking/dnsd.md)
for how it checks replies.
