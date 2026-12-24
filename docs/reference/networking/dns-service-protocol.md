---
title: The /svc/dns protocol
description: Resolve wire layout, statuses, timeouts, limits and the sumi_net::resolve client call.
audience: reference
subsystem: networking
topic: dns-service-protocol
order: 40
sources:
  - crates/sumi-proto/src/dns.rs
  - crates/sumi-proto/src/header.rs
  - crates/sumi-proto/src/lib.rs
  - crates/sumi-proto/src/tests.rs
  - user-std/dnsd/src/program.rs
  - user-std/dnsd/src/resolver.rs
  - user-std/dnsd/src/name.rs
  - user-std/dnsd/src/limits.rs
  - user-std/dnsd/src/cache.rs
  - user-std/dnsd/src/wire.rs
  - user-std/dnsd/src/tests.rs
  - crates/sumi-net/src/lib.rs
  - crates/sumi-net/src/tests.rs
status: current
verified_at: "acc89746137f848171070e0df2305a2895864cd7"
---

# The /svc/dns protocol

This page gives the message contract of `dnsd`'s name service at revision `dcb30385`
(phase 11, milestone 5). The codec is `sumi_proto::dns`. The protocol has one request:
`Resolve` turns a name into IPv4 addresses. Reverse lookup is not offered. For a worked
example, see [resolving names](../../developers/networking/resolving-names.md).

## Opening the service

Open `""` on `/svc/dns` (`dns::PATH`) through your view, without the `NODE` flag. Any
program whose view keeps `/svc/dns` may ask. Session views keep it. No grant is needed.

| Open | Result |
| --- | --- |
| `""`, no `NODE` flag | A service connection |
| Any other path, or the `NODE` flag | `NOT_FOUND` |
| An open sent on an existing connection | `UNSUPPORTED` |

## Ordinals

The protocol owns the block `0x1800` to `0x180F`. One ordinal is used:

| Ordinal | Request | Reply |
| --- | --- | --- |
| `0x1800` (`RESOLVE`) | `Resolve` | `Resolved` on `OK`, otherwise the status header alone |

Every message starts with the common 16-byte header: `txid` u32, `ordinal` u32,
`status` i32 and `flags` u32, all little-endian. The fields are explained in the
[`/svc/net` protocol](net-service-protocol.md#messages). Neither message carries
handles. `dnsd` closes any handles a request carries and still serves the request.

## Resolve

| Field | Encoding | Rule |
| --- | --- | --- |
| `name` | u8 length, then UTF-8 bytes | At most 253 bytes (`NAME_MAX`), a final `.` included |
| `timeout_ms` | u32, little-endian | 0 to 30,000 (`TIMEOUT_MAX_MS`). 0 means 12,000 (`TIMEOUT_DEFAULT_MS`). |

For example, a request for `ab` with a 1,000 ms timeout has the body `02 61 62 e8 03 00
00`.

The codec checks only the form: the lengths, the UTF-8 encoding, the timeout bound and
that no bytes are left over. `dnsd` applies the name rules itself:

- A final `.` is dropped.
- Each label must be 1 to 63 bytes of ASCII letters, digits, `-` and `_`.
- Case is ignored.

## Resolved

| Field | Encoding | Meaning |
| --- | --- | --- |
| `ttl_s` | u32, little-endian | Seconds the answer may be kept |
| count | u8 | 1 to 16 (`ADDRS_MAX`) |
| `addrs` | count × 4 bytes | IPv4 addresses in network order |

| Source of the answer | `ttl_s` |
| --- | --- |
| `localhost`, `*.localhost` (127.0.0.1), a dotted-quad name | 86,400 |
| [`/etc/hosts`](hosts-file.md) | 5 |
| A DNS server | The smallest TTL of the records used, clamped to 5 to 86,400 |
| `dnsd`'s cache | Whole seconds left, at least 1 |

## Statuses

| Status | Value | Meaning |
| --- | --- | --- |
| `OK` | 0 | `Resolved` follows. |
| `NOT_FOUND` | −100 | The name has no IPv4 address. The server returned a name error, or no A record for the name or its CNAME chain. This negative answer is cached for 30 s. |
| `TIMED_OUT` | −9 | No server answered in time. Servers that all fail or stay silent end here, never in `UNAVAILABLE`. |
| `UNAVAILABLE` | −103 | `dnsd` knows no DNS server, or `netd` is gone. This status comes at once and is not a timeout. |
| `BUSY` | −107 | The asking app already has 8 queries outstanding, or all apps together have 32. |
| `INVALID` | −3 | The name breaks the name rules. |
| `BAD_MESSAGE` | −106 | The request does not decode: a name over 253 bytes, invalid UTF-8, a timeout over 30,000, nonzero flags, or a wrong length. |
| `UNSUPPORTED` | −102 | An ordinal other than `RESOLVE`. |

`dnsd` does not answer a message with `txid` 0, a status other than `OK`, or no full
header. The query limits count by the app in the kernel's stamp, never by uid. They apply
only to requests that need a server.

## Answering order and timing

`dnsd` answers from the first source that knows the name:

1. The name rules (`INVALID`).
2. `localhost` and dotted-quad names.
3. `/etc/hosts`.
4. The cache.
5. With no server known: `UNAVAILABLE`.
6. Past the query limits: `BUSY`.
7. A query to the servers.

Steps 1 to 4 never wait on `netd`.

A query uses the first three servers `netd` reports, taking the interfaces in order.
Each attempt to reach a server is a *try*. A try waits 2 s. `dnsd` tries the servers in
order and goes through the list twice. The query ends `TIMED_OUT` when the tries run out
or the request's `timeout_ms` passes, whichever comes first.

| Servers known | Longest wait |
| --- | --- |
| 1 | 4 s |
| 2 | 8 s |
| 3 | 12 s |

So a `timeout_ms` above 12,000 does not lengthen a query at this revision. A server error
or a truncated reply moves on to the next try and is not cached. A reply that does not
match the query is dropped, and the try keeps waiting (invariant NET9).

When `netd` goes, `dnsd` answers every pending query `UNAVAILABLE`. When the client
closes its connection, its queries end and `dnsd` answers no one.

## sumi_net::resolve

```text
pub fn resolve<K: Kernel>(
    k: K,
    view: Handle,
    name: &str,
    deadline_ns: u64,
) -> Result<Resolved, NetError>
```

The call opens `/svc/dns` through `view`, sends one `Resolve`, waits until
`deadline_ns`, then closes the connection. `deadline_ns` is an absolute time on the clock
`K::clock_ns` reads, in nanoseconds since boot. The request's `timeout_ms` is the time
left, rounded up to whole milliseconds and capped at 30,000. It is never 0, so the call
never asks for the 12 s default by accident. The call keeps no cache.

| Result | Cause |
| --- | --- |
| `Ok(Resolved)` | `OK` |
| `NetError::NotFound` | `NOT_FOUND` |
| `NetError::TimedOut` | `dnsd` answered `TIMED_OUT`. |
| `NetError::Unreachable` | `UNAVAILABLE`, no `/svc/dns` in the view, or `dnsd` gone (the open failed or the connection closed) |
| `NetError::Busy` | `BUSY` |
| `NetError::Invalid` | `INVALID` or `BAD_MESSAGE`, including a name over 253 bytes, which is refused before anything is sent |
| `NetError::Deadline` | The caller's deadline passed while waiting, or had already passed, in which case nothing is sent |
| `NetError::Other(status)` | Any other status, such as `UNSUPPORTED` |

## Evidence

The codec's layout, bounds and random-input checks are in `crates/sumi-proto/src/dns.rs`
(`dns_round_trips`, `dns_refuses_oversize`, `dns_fixed_bytes`,
`dns_random_bytes_never_panic`). The ordinal block is checked by
`dns_ordinals_are_unique` in `crates/sumi-proto/src/tests.rs`. `dnsd`'s decisions are
tested in `user-std/dnsd/src/tests.rs`. The client mapping is tested by
`resolve_maps_statuses` and `resolve_when_dnsd_closes_mid_call_is_unreachable` in
`crates/sumi-net/src/tests.rs`. Reply acceptance is invariant NET9. See
[`dnsd`: trusting no reply](../../internals/networking/dnsd.md) for the design.
