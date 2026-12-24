---
title: Resolving names
description: Look up IPv4 addresses with std::net or with sumi_net::resolve, and handle each failure.
audience: developers
subsystem: networking
topic: resolving-names
status: current
verified_at: "9bc26597434e3c55924149befd5b11d276239032"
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
  - user-std/appd/src/terminal.rs
  - user-std/tools/src/bin/host.rs
  - user/testconf/login-system.conf
  - xtask/src/user.rs
---

# Resolving names

Your program has a name such as `build.lan` and needs an address to connect
to.

> **Start with `std::net`.** Most programs give the name to
> `TcpStream::connect("build.lan:80")`, or call `to_socket_addrs()` for the
> addresses. That needs no extra crate. See
> [Use the network with std::net](std-net.md).

This page is for code in this repository that needs more than that: how long
an answer may be kept (its TTL), a deadline of its own, every failure told
apart, or a `no_std` program. Such code asks the name service, `dnsd`, through
one call in the `sumi-net` client crate. `std::net` uses the same call. The
`host` command is an example.

`sumi-net` is an **internal client crate**, not a supported SDK. Its interface
may change without notice.

## Requirements

- A program built in this repository for the Sumi target, with `sumi-net`,
  `sumi-proto` and `sumi-rt` as path dependencies. The example below follows
  the layout of `user/testprogs`.
- A view that keeps `/svc/dns`. Console sessions keep it, and so do desktop
  terminals (ruling R8). A program started there can resolve names, unless it
  was started with Fude's `only` and without `net`. Apps opened from the
  desktop cannot. A service lists it in its `ns` line in the service
  configuration, for example `ns = /boot /svc/net /svc/dns`.
- No grant or capability. Any program whose view keeps `/svc/dns` may ask.

## The call

```text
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
- `deadline_ns` is an absolute time on the monotonic clock (time since boot,
  not the date), as returned by `sumi_rt::deadline_after`.

Each call opens `/svc/dns`, sends one request and closes the connection. The
time left until your deadline goes to `dnsd` as the request's timeout, rounded
up to whole milliseconds and capped at 30 seconds.

On success, `Resolved` holds `addrs`, a list of 1 to 16 IPv4 addresses as
`[u8; 4]`, and `ttl_s`, the seconds you may keep them.

## Example

The shortest program that does this is the `host` command, in
`user-std/tools/src/bin/host.rs`. The one below looks up one name and logs
the first address. It uses the same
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

To run it, add it as a `[[bin]]` in `user/testprogs/Cargo.toml` and give
it a `Program` entry in `xtask/src/user.rs` that places it in `/boot/bin`,
as `dnscheck`'s does. Then give it a `[service]` section whose `ns` keeps
`/svc/dns`, for example in `user/testconf/login-system.conf` for the login
boot, and look for its line in the boot log.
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

## Listening services

A service that listens with a grant must exit when `netd` restarts (ruling
R6). That rule and `sumi_net::grant_gone` are explained in
[Sockets with the internal sumi-net crate](sockets.md#when-netd-restarts).

## Evidence and limits of this page

The behavior above is checked on the host by `resolve_maps_statuses`,
`resolve_when_dnsd_closes_mid_call_is_unreachable`
and `resolve_leaks_nothing_when_the_open_or_call_fails` in
`crates/sumi-net/src/tests.rs`. In the guest, `dnscheck` resolved through
`resolve` in the login boot of 21 December 2026, as recorded under NET9 in
the [invariants](../../invariants.md#18-network-phase-11), and `host` did in
those of 22 December 2026, on x86 and aarch64. The example on this page was
not itself built or run.

**Further reading:** [How names are resolved](../../administration/networking/name-resolution.md)
for the sources `dnsd` consults, and [`dnsd`: trusting no reply](../../internals/networking/dnsd.md)
for how it checks replies.
