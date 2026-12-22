---
title: /etc/hosts
description: Line format, name rules, limits, precedence, TTL and reload of dnsd's hosts file.
audience: reference
subsystem: networking
topic: hosts-file
order: 20
sources:
  - user-std/dnsd/src/hosts.rs
  - user-std/dnsd/src/name.rs
  - user-std/dnsd/src/resolver.rs
  - user-std/dnsd/src/cache.rs
  - user-std/dnsd/src/program.rs
  - user-std/dnsd/src/tests.rs
status: current
verified_at: "dcb303850e0ceb26527cdc66b9166746eb3bd8b7"
---

# /etc/hosts

This page describes how `dnsd` reads the file at revision `dcb30385` (phase 11,
milestone 5). The file maps names to IPv4 addresses, ahead of any DNS server. Only
`dnsd` reads it, through its view of `/etc`. For the whole lookup order, see
[how names are resolved](../../administration/networking/name-resolution.md).

## Syntax

```text
ADDRESS NAME [ALIAS …]
```

A `#` starts a comment that runs to the end of the line. Words are separated by ASCII
whitespace. Each name and alias on a line maps to the line's address.

| Element | Rule |
| --- | --- |
| `ADDRESS` | IPv4 dotted quad: four decimal parts, each 0 to 255, with no leading zero (`010.0.0.1` is refused, as in [`/etc/net.conf`](net-conf.md) and in the network tools). Any IPv4 value is accepted, including 0.0.0.0 and 127.0.0.0/8. |
| `NAME`, `ALIAS` | At most 253 bytes, a final `.` included. A final `.` is dropped. Each label is 1 to 63 bytes of ASCII letters, digits, `-` and `_`. Case is ignored, and names are stored in lowercase. |

## Skipped lines

`dnsd` skips a bad line whole and keeps the rest. Skipping is silent. It logs no line
and returns no error.

| Line | Result |
| --- | --- |
| The address is not an IPv4 dotted quad (IPv6, `300.1.1.1`, `010.0.0.1`) | Skipped |
| Any name on the line breaks the name rules | Skipped, including its valid names |
| An address with no name | Adds nothing |
| Bytes that are not UTF-8 | Read lossily. Only that line is affected: its name breaks the rules, or the bad bytes sit in its comment. |

## Limits

| Limit | Value | Past the limit |
| --- | --- | --- |
| Bytes read | First 65,536 (64 KiB) | A line cut at the limit is dropped. A file with no newline in its first 64 KiB gives nothing. |
| Names kept | 1,024 | A new name past the limit is ignored. Names already kept still collect addresses. |
| Addresses per name | 16 | Later addresses for that name are ignored. |

A name on several lines collects their addresses in file order. A repeated address is
listed once.

## Lookup order and answers

`dnsd` answers a `Resolve` request from the first source that knows the name:

1. The name rules. A name that breaks them is answered `INVALID`.
2. `localhost` and any name ending in `.localhost`, which give 127.0.0.1.
3. A dotted-quad name, which gives its own address.
4. `/etc/hosts`.
5. `dnsd`'s cache.
6. The DNS servers.

So `/etc/hosts` cannot override `localhost` or a dotted-quad name. A name the file does
not list falls through to the cache and the servers. The file never makes a name
`NOT_FOUND`. `host NAME` prints the answer, whichever source it came from.

| Property | Value |
| --- | --- |
| Addresses returned | The name's addresses in file order, 1 to 16 |
| `ttl_s` in the `Resolved` reply | 5 |
| Cached | No. Each request reads the file's current entries. |

## Reloading

`dnsd` checks the file before each `Resolve` request it decodes. It rereads the file
when its size or modification time differs from the last read. The first request always
reads it.

| File state | Effect |
| --- | --- |
| Missing | No names. This is not an error. |
| Metadata or contents cannot be read | `dnsd` keeps the last copy, logs `dnsd: /etc/hosts: <error>; the last copy stands` and tries again at the next request. Trouble lines are limited to 8 per 10 s. |

**Warning.** `dnsd` detects a change by size and modification time only. An edit that
keeps both the same is not picked up until one of them changes.

## Example

```text
# Test hosts
10.0.2.100  echo.test
10.0.2.2    gateway.test gw.test   # two names, one address
::1         localhost6             # skipped: not IPv4
```

The parser is host-tested in `user-std/dnsd/src/tests.rs`
(`hosts_reread_and_bad_lines_skipped`, `hosts_bytes_are_cut_and_read_lossily`,
`local_answers_need_no_server`). The reply format is in the
[`/svc/dns` protocol](dns-service-protocol.md).
