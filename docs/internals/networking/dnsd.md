---
title: "dnsd: trusting no reply"
description: How dnsd decides which DNS replies to believe and keeps its work bounded.
audience: internals
subsystem: networking
topic: dnsd
status: current
verified_at: "4e757f7118c5008991c5d8350ca6291890ec89c7"
order: 30
sources:
  - user-std/dnsd/src/
  - user-std/netd/src/ports.rs
  - crates/sumi-proto/src/dns.rs
  - crates/sumi-net/src/lib.rs
  - user/testprogs/src/bin/dnsfake.rs
  - user/testprogs/src/bin/dnscheck.rs
  - user/conf/services-system.conf
---

# `dnsd`: trusting no reply

A DNS reply is a UDP datagram, and anyone who can send a datagram to the
machine can send one that looks like a reply. If `dnsd` believed the first
datagram that arrived, an attacker could answer `bank.example` with their own
address before the real server did. Every program on the machine would then
connect to the wrong host, for as long as the forged answer stayed cached.

This chapter explains how `dnsd`, Sumi's name service, decides which replies
to believe and how it keeps its own work bounded.

**Prerequisites.** You should know UDP, the shape of a DNS message (RFC 1035
§4) and Sumi's handles and channels. The
[networking overview](../../subsystems/networking/README.md) introduces
`netd` and the `sumi-net` client crate, and the [`netd` chapter](netd.md)
explains the sockets and ephemeral ports `dnsd` uses.

**After reading this chapter you should be able to:**

- explain why a resolver must match each reply to its query, and what an
  attacker must guess to forge one;
- trace a lookup through `dnsd` from request to answer, naming the code that
  takes each step;
- say which guarantees invariant NET9 gives and which tests support them.

## The problem: replies are untrusted input

A *stub resolver* sends a question to a recursive DNS server and waits for an
answer. Three attacks matter for a stub on a shared network.

- **Spoofing.** An attacker who sees no traffic (an *off-path* attacker) sends
  forged replies and hopes one matches. The resolver must reject any reply
  that does not carry values only the real query could know.
- **Cache poisoning.** A reply may carry extra records: an authority section,
  an additional section, or answers for names that were not asked. A resolver
  that caches them lets one forged or malicious reply plant many false names.
  Kaminsky's 2008 attack combined both ideas to poison whole domains.
- **Malformed messages.** A reply's counts, lengths and compression pointers
  are all chosen by the sender. A parser that trusts them can read out of
  bounds or loop forever.

The usual defence against spoofing is to make the matching values hard to
guess. The 16-bit query ID alone gives 65 536 choices, which an attacker can
flood through. RFC 5452 adds a random source port, which multiplies the
search space. A resolver then accepts only a reply whose ID, port, server
address and question all match.

## The model

`dnsd` is a stub resolver. It answers requests from programs on the machine
and asks the recursive servers that `netd` reports. It never recurses itself.

**Design decision.** `dnsd` is a separate service from `netd` (design D6).
Resolver code grows over time, and a fault in it should restart only the name
service, not the service that holds every TCP connection.

`dnsd` is an ordinary `netd` client with no grant. It reaches the network
only through UDP sockets that it opens on `/svc/net`, like any program. It
publishes `/svc/dns`. Its view keeps `/boot`, `/etc` (for `/etc/hosts`) and
`/svc/net`, as its section in `user/conf/services-system.conf` shows.

The code is split in two, as in `netd` and `privd`.

- **The library** (`user-std/dnsd/src/lib.rs` and its modules) makes every
  decision and makes no system call. Its centre is `resolver::Resolver`, a
  state machine. Events go in: a request, a reply on a query socket, the
  time, `netd`'s server list, a client gone, `netd` gone. A list of
  `resolver::Action` values comes out. The host tests drive it with a hand-set
  clock.
- **The program** (`user-std/dnsd/src/program.rs`) owns the port loop and the
  sockets and carries out each action. It decides nothing about a query.

The actions are few.

| Action | What the program does |
| --- | --- |
| `Open { try_id, server, bytes }` | Bind on port 0, connect to `server:53`, send `bytes`. |
| `Close { try_id }` | Drop that socket, which closes it in `netd`. |
| `Answer { client, result }` | Reply to the request: `Resolved` on success, else the bare status. |
| `AskServers` | Ask `netd` for its status and pass the DNS servers to `Resolver::servers`. |
| `Dropped { why }` | Log a rate-limited trouble line for a dropped reply. |

### Where an answer comes from

`Resolver::local` answers what needs no server: the name rules
(`name::normalize`, `INVALID` if broken), `localhost` and `*.localhost`
(127.0.0.1, RFC 6761), a dotted-quad name, `/etc/hosts` (`hosts::Hosts`) and
the cache (`cache::Cache`). Only a `resolver::Miss` goes on to
`Resolver::query`. This split comes from the milestone 3 fix wave: a local
answer never waits on `netd`.

`Resolver::query` answers `UNAVAILABLE` at once if no server is known and
`BUSY` past the limits. Otherwise it records a query and starts its first
try.

### One socket per try

A *try* is one query sent to one server. `Resolver::start_try` gives each try
three fresh values.

- **A try ID** (`TryId`), never reused. The program keys the try's socket by
  it.
- **A DNS ID** of 16 bits from the resolver's own xorshift64* generator,
  seeded once from `random_get`. It is never the previous try's ID for the
  same query.
- **A socket.** `Dnsd::open_socket` binds on port 0, and `netd` draws each
  ephemeral port at random from 49152 to 65535 (`ports::Ephemeral::next` in
  `user-std/netd/src/ports.rs`). The socket is connected to the server's
  port 53, so `netd` delivers only that peer's datagrams to it (NET4).

A query uses the first three servers `netd` reports (`SERVERS_MAX`), in order,
twice (`ROUNDS`), each try waiting 2 seconds (`TRY_NS`). A query therefore
ends within 12 seconds, or at the client's `timeout_ms` if that is sooner.
A timeout of 0 means 12 seconds. The protocol refuses more than 30 seconds
(`sumi_proto::dns::TIMEOUT_MAX_MS`, `BAD_MESSAGE`), and `sumi_net::resolve`
never asks for more.

**Derived cost.** An off-path attacker must guess both the DNS ID (65 536
values) and the source port (16 384 values) within one 2-second window, about
2^30 combinations. This is a derived figure, not a measurement. The
generators are xorshift64*, which is not a cryptographic generator. NET4
records the same limit for ports. `dnsd` sends names in lowercase and compares
them without regard to case, so it does not use letter case as extra entropy
(the "0x20" technique).

### Matching a reply

`Resolver::reply` receives each datagram with the try it arrived on and its
sender. It accepts the datagram as an answer only if every check passes.

1. The try is still current. Otherwise the reply is dropped as
   `Dropped::Late`.
2. The sender is the try's server and port 53, or `Dropped::WrongPeer`. The
   connected socket already ensures this. The resolver checks again so that
   the library does not depend on the program.
3. `wire::answer` accepts it. Otherwise the reason is a `wire::Rejected` value.
   - `WrongId`: the ID is not the try's.
   - `NotReply`: `QR` is unset or the opcode is not a standard query.
   - `WrongQuestion`: not exactly one question, or not the asked name (case
     ignored), type A, class IN.
   - `Malformed`: anything that does not fit the message.

A rejected reply changes nothing else. The query keeps waiting for the right
reply or its next try.

### Parsing without trusting

Once the header and the question match, `wire::answer` walks every record of
all three sections, even the ones it ignores, so that a bad count anywhere
rejects the whole message. A truncated reply (`TC` set) is a failed try
before the walk. `read_name` reads names under fixed bounds.

- A compression pointer must point to an earlier offset than itself. This
  rules out loops without a visited set.
- At most 32 pointer jumps per name (`JUMPS_MAX`).
- A name is at most 255 bytes on the wire (`WIRE_NAME_MAX`).
- A label kind other than a length or a pointer is malformed.
- An A record of class IN in the answer section must have exactly 4 bytes of
  data. Records of other classes are skipped.

Every read goes through `get` or a checked helper (`be16`, `be32`), so no
input can index out of bounds.

### What an accepted reply may say

Only the answer section's records of class IN are used, and only two types:
A and CNAME. `wire::answer` returns an `Answer`.

- **`Found { addrs, ttl_s }`.** Addresses come only from A records owned by
  the asked name, or by a name its CNAME chain reaches inside this reply. The
  chain is followed for at most 8 steps (`CNAME_STEPS_MAX`). At most 16
  addresses are kept. `ttl_s` is the least TTL of the records used. A TTL with
  its top bit set reads as 0 (RFC 2181 §8).
- **`NoSuchName`.** A name error (`RCODE` 3), or `NOERROR` with no A record
  for the name or any name on its CNAME chain. `dnsd` sets `RD`, so the server
  chases the chain itself; a CNAME to a name with no IPv4 address (an
  IPv6-only host, say) is a real no-data answer (RFC 2308 §2.2), not a
  failure.
- **`Failed`.** A truncated reply (`TC`), any other server error, or a chain
  longer than 8 steps (a loop runs into this bound). The try has failed and
  the next server is asked.

Only the asked name is ever cached, under its own name. Authority records,
additional records and answers for other names are never used or cached.
This is the defence against cache poisoning: one reply can affect at most the
name that was asked.

### The cache

`cache::Cache` holds at most 512 names (`CACHE_MAX`). A found name is kept for
its TTL clamped to 5 to 86 400 seconds (`clamp_ttl`). A negative answer is
kept 30 seconds (`NEGATIVE_TTL_S`). When the cache is full, the entry that
expires first is evicted. A `Failed` try caches nothing.

### Ending a query

| Outcome | Result | Cached |
| --- | --- | --- |
| A try returns `Found` | `OK`, `Resolved { ttl_s, addrs }`, TTL clamped | Yes, for the TTL |
| A try returns `NoSuchName` | `NOT_FOUND` | Yes, 30 s |
| A try returns `Failed` | The next try starts at once | No |
| A try's 2 s run out (`Resolver::tick`) | The next try starts | No |
| No tries left, or the deadline passes | `TIMED_OUT` | No |
| No server known | `UNAVAILABLE`, at once | No |
| `netd` goes (`Resolver::netd_gone`) | `UNAVAILABLE` for every pending query | No |
| The client goes (`Resolver::client_gone`) | Nobody is answered; sockets and slots freed | No |

A server that fails and one that stays silent both end as `TIMED_OUT`, never
`UNAVAILABLE`. `UNAVAILABLE` means `dnsd` had nobody to ask.

### Bounded work

`limits::Queries` allows 8 outstanding queries per app (`QUERIES_PER_APP`)
and 32 in total (`QUERIES_TOTAL`), `BUSY` past either. Apps are counted by
the kernel's stamp on each request, never by user ID. Each query holds at
most one socket at a time, so `dnsd` never needs more than 32 sockets. That
is below its share of 64 sockets in `netd` (NET6), so `dnsd`'s own limit
binds first and `netd` never has to refuse it.

The program limits its trouble lines to 8 per 10 seconds (`trouble::Trouble`)
and counts the rest in one line, so a flood of forged replies cannot flood
the log.

### Knowing the servers

`netd` sends no notice when its DNS servers change, so `dnsd` asks for the
status itself. It asks at start, on every reconnect, and before a request
that needs a server when the list is unknown, older than 5 seconds
(`SERVERS_STALE_NS`) or empty for 1 second (`SERVERS_EMPTY_NS`). The last case
exists because a list asked as `netd` starts is empty until DHCP answers. The
program checks this with `Resolver::take_servers_needed` before handing over a
miss. After a round of tries with no answer the resolver applies the same
staleness test and may emit `AskServers`. A query keeps the server list it
started with.

### When `netd` goes

The program watches its connection to `netd` for `SIG_PEER_CLOSED`. A
`Reset` from a socket open or a status call also counts as `netd` gone. Then
`Dnsd::netd_gone` drops every query socket, the resolver answers every pending
query `UNAVAILABLE` and forgets the server list, and `/svc/net` is opened
again after 1 second. Each reopen that fails doubles the wait, up to 32
seconds (`backoff::Backoff`). Reaching `netd` again restarts the wait at
1 second, and so does losing a `netd` that was reached. A connection that
comes but cannot be watched for `SIG_PEER_CLOSED` is let go the same way
(pending queries answered `UNAVAILABLE`), with a rate-limited trouble line
naming the error, but counts as a reopen that failed: the wait is not
restarted, so a watch that keeps failing backs off to 32 seconds rather than
retrying every second. The reopen is
asynchronous: the `Open` is sent and its answer arrives on the port, so
`dnsd` keeps answering local names meanwhile. `dnsd` does not exit. It
needs no grant, so it can recover by itself.

If `netd` cannot be reached when `dnsd` starts (it waits up to 2 seconds),
`dnsd` serves anyway and answers queries that need a server `UNAVAILABLE`
until the reopen finds `netd`.

If `dnsd` itself fails, `init` starts it again (`restart = always`). Its cache
and pending queries are lost, since nothing is kept on disk. A client waiting
on a request sees its connection close, which `sumi_net::resolve` reports as
`NetError::Unreachable`.

## Worked example: a forged reply is dropped

The login test boot checks this path with two test programs. `dnsfake` is a
fake DNS server on UDP 127.0.0.1:53 inside the guest. The test disk's
`/etc/net.conf` says `net0 = dhcp dns 127.0.0.1`, so `netd` reports one
server, 127.0.0.1. For the name `spoofed.test`, `dnsfake` first sends a reply
whose ID has its low bit flipped, with the address 10.0.2.66, then the correct
reply with 10.0.2.78 and a TTL of 60 seconds. `dnscheck` asks for the name
through `sumi_net::resolve`
with a 15-second deadline.

The DNS ID and port below are examples. Each run draws different values.

```mermaid
sequenceDiagram
    participant C as dnscheck
    participant D as dnsd
    participant N as netd
    participant F as dnsfake (127.0.0.1:53)
    C->>D: Resolve { name: "spoofed.test", timeout_ms: 15000 }
    Note over D: local(): not localhost, not a quad,<br/>not in /etc/hosts, not cached: Miss
    D->>N: UDP socket, bind 0.0.0.0:0, connect 127.0.0.1:53
    Note over N: random ephemeral port, e.g. 51234
    D->>F: query, id 0x5a3c (via netd)
    F-->>D: reply, id 0x5a3d, A 10.0.2.66
    Note over D: wire::answer: Rejected::WrongId<br/>dropped, logged, query waits
    F-->>D: reply, id 0x5a3c, A 10.0.2.78, TTL 60
    Note over D: Found, cache spoofed.test for 60 s,<br/>Close the try's socket
    D->>C: OK, Resolved { ttl_s: 60, addrs: [10.0.2.78] }
```

**Figure 1. A reply with the wrong ID is dropped and the right one accepted.**
`dnscheck` sends one request. `dnsd` opens a socket for the try and sends the
query through `netd`. The first reply carries the wrong ID and is dropped.
The second matches and is answered and cached.

Step by step:

1. `sumi_net::resolve` opens `/svc/dns` and sends `Resolve` with the time left,
   rounded up to whole milliseconds: at most 15 000.
2. `Dnsd::request` rereads `/etc/hosts` if it changed. The test disk's file
   names only `echo.test` and `web.test`. `Resolver::local` finds no answer and
   returns a `Miss`.
3. `Resolver::query` starts a query with a deadline 15 seconds away.
   `start_try` draws a DNS ID, say 0x5a3c, and returns
   `Open { try_id: TryId(3), server: 127.0.0.1, bytes }`. `dnscheck` asked for
   two names that needed a server before, so this is the third try. Here `bytes`
   is 30 bytes: the 12-byte header, the name `spoofed.test` as 14 bytes on the
   wire (`07 spoofed 04 test 00`), and type A and class IN.
4. `Dnsd::open_socket` binds on port 0. `netd` picks a random free ephemeral
   port, connects the socket to 127.0.0.1:53 and sends the query.
5. `dnsfake` sends the reply with ID 0x5a3d. `Dnsd::drain_socket` passes it to
   `Resolver::reply`. The try is current and the sender is 127.0.0.1:53, but
   `wire::answer` stops at the ID and returns `Rejected::WrongId`. The resolver
   counts the drop and emits `Dropped`. The program logs
   `dnsd: dropped a reply with another id`. The query is untouched.
6. The reply with ID 0x5a3c passes every check. Its answer section holds one
   A record for the asked name, reached by a compression pointer to the
   question, so `wire::answer` returns `Found { addrs: [10.0.2.78], ttl_s: 60 }`.
7. 60 is inside the 5 to 86 400 range, so the clamped TTL is 60. The cache
   stores `spoofed.test` until 60 seconds from now. `finish` emits
   `Close { try_id: TryId(3) }` and the answer, and frees the query's slot.
8. `resolve` decodes `Resolved` and `dnscheck` logs
   `dnscheck: spoofed.test 10.0.2.78 ok`.

Had the forged reply carried the right ID, the attacker would also have had
to send it from 127.0.0.1:53 to the socket's random port before the real
reply arrived. With the real server on loopback, as here, that is not
possible from outside the machine. On a real network it is the 2^30 guess
described above.

**What this example can and cannot show.** The forged reply carries
10.0.2.66, the right one 10.0.2.78. Had `dnsd` wrongly accepted the first
reply, `dnscheck` would get 10.0.2.66 and fail the boot. The login boots of
22 December 2026, on x86 and aarch64, ran with the two addresses. (Until
milestone 3's fix wave both replies carried 10.0.2.78, so the run of
21 December showed the drop only in its
`dnsd: dropped a reply with another id` line.) The rule itself is enforced on the
host by `reply_must_match_query`. If `dnsfake` never sent a correct reply, both tries
would run out and `dnscheck` would get `TIMED_OUT` after about 4 seconds.

## Guarantees and evidence

**Invariant.** [NET9](../../invariants.md#18-network-phase-11): `dnsd`
accepts only replies that match its query, and a malformed reply never panics
it. The entry lists the checks above, the limits, and the code that holds
them.

**Invariant.** [NET4](../../invariants.md#18-network-phase-11): a UDP socket
bound on an ephemeral port without a grant takes datagrams only from peers it
has sent to or is connected to. Ephemeral ports are drawn at random. Both
properties support NET9's matching.

The host tests in `user-std/dnsd/src/tests.rs` check the library. Run them
with `cargo test --manifest-path user-std/Cargo.toml -p dnsd --lib`.

Each claim, then the tests that check it:

- A reply must match id, flags, question and sender: `reply_must_match_query`.
- No input panics the parser: `random_replies_never_panic` (10 000 seeded inputs of three kinds).
- Pointer loops and forward pointers are rejected: `pointer_loops_and_forward_pointers_drop`.
- CNAME chains are followed and bounded; one that ends with no address is `NOT_FOUND`, kept 30 s:
  `cname_chain_is_followed_and_bounded`, `cname_to_a_name_without_an_address_is_not_found`.
- Extra records never reach the cache: `unrelated_records_never_cached`.
- Each try has a fresh ID; late replies are dropped: `each_try_has_a_fresh_id`,
  `late_reply_is_dropped`.
- Timing and server use are bounded: `silent_server_times_out_in_bounds`, `servers_capped_at_three`,
  `no_server_is_unavailable`.
- Per-app and total limits hold, and a gone client frees its slots: `query_limits_hold`,
  `client_gone_frees_its_queries`.
- `netd` gone fails pending queries; reopens back off: `netd_gone_fails_pending_queries`,
  `reopen_waits_start_at_one_second_and_double`.
- Server list refresh: `servers_are_asked_again_when_stale`,
  `empty_servers_are_asked_before_the_answer`.
- Local answers need no server: `local_answers_need_no_server`,
  `localhost_and_dotted_quads_answer_at_once`.
- Names, hosts file and cache: `names_are_normalized_or_refused`,
  `hosts_reread_and_bad_lines_skipped`, `hosts_bytes_are_cut_and_read_lossily`,
  `cache_respects_ttl_and_negative_answers`.

In the guest, the x86 login boot of 21 December 2026 logged the worked
example's lines, `dnsd: dropped a reply with another id` and then
`dnscheck: spoofed.test 10.0.2.78 ok`, as recorded in NET9's status. The
aarch64 machine had no network card then, and so no server, and logged
`dnscheck: no DNS server ok`. It has the card since 22 December 2026, and logged
the worked example's lines that day, as x86 did. In the same boots `host` looked
up a name from `/etc/hosts` and one that the fake server denied.

**Limits of this evidence.** NET9's status says which paths of the program have
run in no guest. Every machine whose boots run `netd` has a card now, so `dnsd`
without any server is tested on the host only. The boot's
automated steps do not require the drop line, as the worked example
explains. No guest check sends a query on the wire through `net0`: the fake
server is on loopback (milestone 3 plan, decision 1). The 2^30 figure is
derived, not measured, and no test attacks the port and ID together.

## Alternatives considered

- **A vendored `no_std` DNS crate or an own parser.** The design left this to
  the builder. The plan records the choice as an own parser with no new
  dependency, and gives no further reason. What `dnsd` parses is small: one
  question, A and CNAME records, and the rejection rules of NET9, each pinned
  by a test. A vendored crate would have come under the third-party rules in
  section 14 of the invariants, as smoltcp did.
- **TCP fallback.** Left out (plan decision 7). A truncated reply fails the
  try and the next server is asked. `dnsd` sends no EDNS0 record, so servers
  keep UDP replies within 512 bytes. A name whose A records do not fit in 512
  bytes cannot be resolved today.
- **Reverse lookup.** Left out by ruling (design §5.5). `Resolve` maps names
  to addresses only.
- **DNS inside `netd`.** Rejected in design D6, as explained in the model.

## Summary

The worked example showed the central rule: a reply is believed only when it
arrives on the try's own socket, from the try's server, with the try's random
ID and the exact question. Everything else in `dnsd` keeps that rule cheap and
safe. The parser rejects any malformed message without panicking. Only the
asked name is cached. Every query ends within a fixed time, and no app can
take more than its share.

**Implementation.** Start with `Resolver::local`, `Resolver::query` and
`Resolver::reply` in `user-std/dnsd/src/resolver.rs`, then `wire::answer` and
`read_name` in `user-std/dnsd/src/wire.rs`. The program's `Dnsd::request`,
`Dnsd::open_socket` and `Dnsd::drain_socket` are in
`user-std/dnsd/src/program.rs`.

**Further reading.**

- RFC 1035 §4, the DNS message format.
- RFC 5452, measures for making DNS more resilient against forged answers.
- RFC 6056, recommendations for transport-protocol port randomization.
- RFC 2181 §8, the TTL rule.
- RFC 6761, special-use names, including `localhost`.
- [How names are resolved](../../administration/networking/name-resolution.md),
  the administrator's view of the same sources.
- [Resolving names](../../developers/networking/resolving-names.md), the
  client call.
- [`netd`: a TCP/IP stack as a service](netd.md), the service whose sockets
  `dnsd` queries through.
