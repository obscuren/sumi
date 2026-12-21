# Phase 11 milestone 3: `dnsd` — implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A name service, `dnsd`, at `/svc/dns`. It answers `Resolve { name, timeout_ms }` from a built-in
`localhost`, `/etc/hosts`, a bounded cache and the DNS servers `netd` reports. It accepts only
replies that match its query (NET9). Milestone 3 also builds four of the owner's rulings of
21 December 2026: R1, R4, R6 and R9.

**Architecture:** `dnsd` is a single-threaded `std` service in the second stage, an ordinary
`netd` client with no grant. It sends each query from a fresh UDP socket on a random ephemeral
port, connected to its server. Its decisions live in a host-tested library: the DNS wire
format, `/etc/hosts`, the cache, the limits and a resolver state machine that returns actions.
`program.rs` only runs those actions over `sumi-net` and a port loop, as in `netd` and
`privd`. Clients call `sumi_net::resolve`, which the tools and `std::net` (milestones 4 and 5)
will use.

**Tech Stack:** Rust: `std` (pinned nightly plus the overlay) for `dnsd`, `no_std` for
`sumi-net`, `sumi-proto` and the kernel. Own DNS parser (no new dependency). QEMU slirp.

**Spec:** `docs/superpowers/specs/2026-12-19-sumi-phase11-networking-design.md` §3 (rulings
R1, R4, R6, R9), §5.3, §5.4, §5.5, §5.7, §6, §7 (NET4, NET9). The master plan's milestone 3
outline: `2026-12-19-sumi-phase11-networking.md`. Milestone 2's plan:
`2026-12-20-sumi-phase11-m2-netd.md`. Open items: `2026-12-19-sumi-phase11-followups.md`.

**Decisions this plan makes** (the spec leaves these to the builder, or the code showed the
spec's wording cannot work as written; each is marked *[plan]* where used; items 1 and 2 go to
the owner with the plan):
1. **The guest check's fake DNS server runs in the guest, not behind `guestfwd`** (approved by
   the owner, 21 December 2026). QEMU's
   `guestfwd` forwards TCP only, and a DNS query is UDP, so spec §6's "answered from a
   `guestfwd` fake server" cannot work. A test service, `dnsfake`, answers on 127.0.0.1:53
   (loopback needs no grant, NET4). The login test disk's `/etc/net.conf` says
   `net0 = dhcp dns 127.0.0.1`: DHCP as before, with the DNS servers set by hand (Task 5
   adds that form). The owner's run disk gets no `net.conf`, so `cargo xtask run` keeps
   slirp's forwarder, 10.0.2.3. Spec §6 is updated in Task 5. Cost: no guest check sends a
  DNS query on the wire through `net0`; the owner's `cargo xtask run` is where that is seen.
2. **R1's restart goes through the admin box, typed by the test** (approved by the owner,
   21 December 2026). `privd` has no box-less
   policy (`password=no` still shows a confirm box), and `netcheck`, a service, has no
   session to ask from. So the login boot does what `LOGIN_ADMIN_BOOT` already does for
   `i8042`: `test`'s shell runs `devctl restart virtio-net` and the steps type the password
   in the box. `netcheck` keeps a transfer going until `netd` reports the driver restarted
  (a new `Iface.driver_restarts` counter, Task 5), at most 240 s. This is the path an
  administrator uses, with no new `privd` mode and no
   policy exception; D6 is unchanged. If the owner agrees, Task 9 rewrites R1's wording (spec
  §3 and §8, the master plan, the follow-ups) from "a policy line, no box" to this.
3. **Random ephemeral ports in `netd`** (pulled in from the follow-ups). NET9 asks for a random
   source port per query, and `netd` hands ephemeral ports out in turn from one random start.
   `ports::Ephemeral::next` draws each port at random (RFC 6056's simple random selection,
   probing on a collision), so `dnsd` binds port 0.
4. **Protocol ordinals:** `sumi_proto::dns` uses `0x1800`–`0x180f` (unused today).
5. **Numbers:**
   - Per app: at most 8 outstanding queries; in total 32 (below `dnsd`'s 64 sockets in `netd`).
   - Cache: 512 entries; a TTL is clamped to 5 s – 86 400 s; a negative answer is kept 30 s.
   - At most 3 servers are used (the first three `netd` reports, interfaces in order). Each try
     waits 2 s; the servers are tried in order, twice, so a query ends within 12 s or at the
     client's timeout (`Resolve.timeout_ms`, at most 30 000; 0 means 12 s), whichever is first.
   - Each try is its own UDP socket on a fresh random port with a fresh random id, connected
     to its server, closed when the try ends.
   - Names: at most 253 bytes, labels of 1–63 bytes of letters, digits, `-` and `_`; a final
     `.` is dropped; matching ignores ASCII case.
   - Replies: at most 16 addresses; a CNAME chain inside one reply is followed for at most
     8 steps; a compression pointer must point to an earlier offset, at most 32 jumps per
     name, a name at most 255 bytes on the wire.
   - `/etc/hosts`: at most 64 KiB and 1024 entries, IPv4 lines only.
6. **Names `dnsd` answers itself:** `localhost` and any name ending in `.localhost` are
   127.0.0.1 (RFC 6761); a dotted-quad name is its own address. Both come before
   `/etc/hosts`.
7. **No server is `UNAVAILABLE` at once**; a server that never answers ends as `TIMED_OUT`
   (`from_error(Error::TimedOut)`; `INVALID` is `from_error(Error::Invalid)`). A name error
   (`RCODE` 3), or `NOERROR` with no A record for the name, is `NOT_FOUND` and cached as a
   negative answer. A truncated reply (`TC`) or a server failure (any other `RCODE`) moves on
   to the next server; no TCP fallback.
8. **`netd` sends no change notice**, so `dnsd` asks for its status before it serves, on
   every reconnect, before a request that needs a server when the list is unknown, empty for
   1 s (a list asked as `netd` starts is empty until its DHCP lease) or older than 5 s, and
   after a round of tries with no answer. (Amended in Task 4's review: as first written, only
   at a cache miss with a list older than 5 s, which refused the first lookup after boot.)
9. **When `netd` is gone**, `dnsd` answers every pending query `UNAVAILABLE` and opens
   `/svc/net` again after 1 s (doubling up to 32 s); it does not exit. (`init` restarting the
   services that depend on a restarted one is the later design talk the owner asked for;
   `dnsd` needs no grant, so it can recover by itself.)
10. **Remembered approvals per target (R4)** apply to `devices.restart`, `net.listen` and
    `net.configure`, the actions with a target the box names; every other action (`run-as-root`,
    `processes.list`, ...) is still remembered by action alone, as today.
11. **Listing every app's sockets** (`net sockets -a`, left "open for milestone 3" in spec §5.4
    and §5.6) moves to milestone 4 with the `net` tool, as an owner question there: a `privd`
    action such as `net.sockets`, like `processes.list` for `ps -a`.

## Global Constraints

- Work only in `.worktrees/phase11-net` on `claude/phase11-net`, rebased on main. Never touch
  other sessions' branches. Merge and push only on the owner's word.
- **No `cargo xtask` until the owner clears a guest run.** Host checks are
  `cargo test -p <crate>` or `cargo test --manifest-path user-std/Cargo.toml -p <crate> --lib`;
  never `--workspace`. Target code is compile-checked as milestone 2 did (`cargo check` for
  the target; the kernel with its own build flags).
- Subagents use opus or sonnet, never fable. Commit messages carry no model identifiers.
- Only Critical or Important review findings block a task. Minors go to Task 10's fix wave.
- Every commit passes the AGENTS.md tier its diff calls for. Tasks 1–8 are **Full** (`netd`,
  `sumi-proto`, untrusted input, config and boot, `privd`, kernel ABI, grants).
- `docs/invariants.md` is updated in the task that builds each rule; each entry stands on its
  own.
- No uid-0 checks. `dnsd` counts by the stamp's app and decides nothing by uid.
- Never run `cargo fmt` on existing crates. Format new files only.

## Review Focus

1. **A reply that does not match, or is built to hurt.** Wrong id, wrong question name or
   type, from another address or port, `QR` unset, counts that overrun the message, a label
   over 63 bytes, a pointer loop or forward pointer, a name over 255 bytes. Expected: dropped,
   counted, never a panic; the query waits on for the right reply or moves on.
   Tests: `reply_must_match_query`, `random_replies_never_panic` (Task 3).
2. **A server that never answers, or no server at all.** Expected: `TIMED_OUT` within 12 s or
   the request's `timeout_ms`; with no server, `UNAVAILABLE` at once; a late reply to a finished
   query is dropped. Tests: `silent_server_times_out_in_bounds`, `no_server_is_unavailable`
   (Task 3).
3. **One app floods `dnsd`.** Expected: its 9th outstanding query is `BUSY`; another app's
   query is still answered; the 33rd in total is `BUSY`. Test: `query_limits_hold` (Task 3).
4. **`/etc/hosts` changes, is missing, or has bad lines.** Expected: the next lookup sees the
   change; a missing file is no error; a bad line is skipped, the rest kept.
   Test: `hosts_reread_and_bad_lines_skipped` (Task 3).
5. **Cache poisoning through extra records.** Expected: only the answer section's records for
   the asked name and its CNAME chain are used; authority and additional records, and answers
   for other names, are never cached. Test: `unrelated_records_never_cached` (Task 3).

Also pinned, outside `dnsd`: a remembered approval for one port or driver never covers another,
and `sudo`'s remembering is unchanged (`remembered_approval_covers_only_its_target`, Task 6); a
narrowed job handle no longer tells its id (`handle_info_hides_a_job_id_without_read`, Task 7);
the password typed for R1 reaches only the box (`Forbid` and the "prompt on 2" guard, Task 9).

## Documentation impact

Readers (`docs/README.md`): administrators (`/etc/hosts`, the `net0 = dhcp dns …` form,
`/svc/dns`), developers (`sumi_net::resolve`, `grant_gone`), and internals (`dnsd`, NET9,
random ephemeral ports, H9's change). `dnsd` is a new subsystem: its topics in the
documentation tree are missing until Task 10 writes them; each task updates the invariants and
spec text it changes.

---

### Task 1: Random ephemeral ports in `netd`

**Files:** Modify `user-std/netd/src/ports.rs` and its tests; NET9's line on ports in the
spec stays as is. Update the follow-ups (the RFC 6056 item is settled).

**Interfaces:**
- `ports::Ephemeral::new(seed: u64)` keeps its signature; the seed still comes from
  `sumi_sys::random_get` in `program.rs`.
- `next(&mut self, in_use: impl Fn(u16) -> bool) -> Option<u16>`: each call draws a random
  port in 49152–65535 from an internal xorshift64* and probes upward, wrapping, past ports in
  use; `None` only when all 16 384 are in use.

- [x] **Step 1:** Failing tests: `ephemeral_ports_are_not_sequential` (100 draws with nothing
  in use: fewer than 5 are the previous port plus one); keep `ephemeral_ports_skip_used_and_wrap`.
- [x] **Step 2:** Implement; `cargo test --manifest-path user-std/Cargo.toml -p netd --lib`.
  **Full** tier.

### Task 2: The resolve protocol and the client

**Files:** Create `crates/sumi-proto/src/dns.rs` (and `pub mod dns` in `lib.rs`). Modify
`crates/sumi-net/src/{lib.rs, socket.rs, tests.rs}`.

**Interfaces:**
- `sumi_proto::dns`: `PATH = "/svc/dns"`; `RESOLVE: u32 = 0x1800`;
  `Resolve { name: String, timeout_ms: u32 }` (`name` at most `NAME_MAX = 253` bytes;
  `timeout_ms` at most 30 000, 0 meaning 12 s); the reply on `OK` is
  `Resolved { ttl_s: u32, addrs: Vec<net::Ipv4> }` (1 to `ADDRS_MAX = 16`); otherwise the
  status alone: `NOT_FOUND`, `TIMED_OUT`, `UNAVAILABLE`, `BUSY`, `INVALID`.
- `sumi_net::resolve<K: Kernel>(k: K, view: Handle, name: &str, deadline_ns: u64) -> Result<dns::Resolved, NetError>`:
  opens `/svc/dns`, asks once with the time left to `deadline_ns` as `timeout_ms` (capped at
  30 000), closes.
  `NetError` gains `NotFound`; `UNAVAILABLE` maps to `Unreachable`; `resolve` maps `TIMED_OUT`
  to `TimedOut` itself (`NetError::from_status` reads it as `Deadline`).
- `UdpSocket::handle(&self) -> Handle`: its control channel, to wait on in a caller's port
  loop, never to read (its doc says so). `recv_from` with a deadline already past returns a
  waiting datagram or event, else `Deadline`, without blocking (it does today; the test pins
  it). A request on the socket can pull a datagram into the client's inbox without a new
  signal, so a port loop polls with `recv_from` after every request it makes on the socket.

- [x] **Step 1:** Failing tests:
  - `sumi-proto`: `dns_round_trips`, `dns_refuses_oversize` (a 254-byte name, 17
    addresses), the fixed-bytes test for `Resolved`, and the fuzz loop over the new decoders;
    the ordinal scan covers `0x1800`.
  - `sumi-net`: `resolve_maps_statuses` (each status to its `NetError`),
    `recv_from_past_deadline_polls`.
- [x] **Step 2:** Implement; `cargo test -p sumi-proto -p sumi-net`; target compile check.
  **Full** tier.

### Task 3: `dnsd`'s decisions (host-tested library)

**Files:** Create `user-std/dnsd/{Cargo.toml, src/lib.rs, src/wire.rs, src/name.rs,
src/hosts.rs, src/cache.rs, src/limits.rs, src/resolver.rs, src/tests.rs}`. Modify
`user-std/Cargo.toml` (members and default-members).

**The seam** *[plan]*: the library makes no system call. `resolver::Resolver` takes events and
returns `Action`s; `program.rs` (Task 4) carries them out.

**Interfaces:**
- `name::normalize(&str) -> Result<String, Status>`: the name rules of decision 5; `INVALID`
  otherwise.
- `wire::query(id: u16, name: &str) -> Vec<u8>` (one question, type A, class IN, `RD` set).
- `wire::answer(reply: &[u8], id: u16, name: &str) -> Result<Answer, Rejected>`, where
  `Answer = Found { addrs: Vec<Ipv4>, ttl_s: u32 } | NoSuchName | Failed`
  (`Failed` = truncated, a server error, or a CNAME chain too long: try the next server;
  `NoSuchName` is kept 30 s) and `Rejected` names why a reply is not this
  query's (wrong id, question, `QR`, malformed). (As built, after the fix wave: the plan
  first named it `Drop` and gave `NoSuchName` a TTL.) TTL is the least of the records
  used; addresses come only from answer-section A records owned by the asked name or a name
  its CNAME chain reaches.
- `hosts::Hosts::parse(text: &str) -> Hosts`; `lookup(&self, name) -> Option<Vec<Ipv4>>`.
  Format: `address name [alias …]`, `#` comments; lines with an IPv6 or bad address are
  skipped.
- `cache::Cache::new(cap: usize)`: `get(name, now) -> Option<Cached>`,
  `put_found(name, addrs, ttl_s, now)`, `put_missing(name, now)` (30 s); the entry that
  expires first is evicted when full.
- `limits::Queries`: `start(app) -> Result<QueryId, Status>` (8 per app, 32 in total →
  `BUSY`), `end(id)`.
- `resolver::Resolver::new(seed: u64)` (the seed from `sumi_sys::random_get`, once; every
  query id comes from the resolver's own xorshift64*), with:
  - `resolve(app, client: ClientRef, name, timeout_ms, hosts: &Hosts, now) -> Vec<Action>`;
  - `servers(&mut self, list: Vec<Ipv4>, now)` (from `netd`'s status; the first three kept);
  - `reply(try_id: TryId, from: (Ipv4, u16), bytes: &[u8], now) -> Vec<Action>`;
  - `client_gone(conn: u64, now) -> Vec<Action>` (the connection's queries end and free their
    slots);
  - as built, `resolve` is `local(client, name, hosts, now) -> Local` (the name rules,
    `localhost`, dotted quads, `/etc/hosts`, the cache; never the server list) and then
    `query(app, Miss, timeout_ms, now)`, so a local answer never waits on `netd` (fix wave);
  - `tick(now) -> Vec<Action>`; `next_wake(&self) -> Option<u64>`; `netd_gone(now) -> Vec<Action>`.
  - `Action = Open { try_id, server: Ipv4, bytes } | Close { try_id } | Answer { client, result: Result<Resolved, Status> } | AskServers | Dropped { why }`
    (`Dropped`: a reply dropped, for the program's count and log line):
    `Open` binds a new socket on port 0, connects it to `server:53` and sends `bytes` (a query
    with this try's id); `Close` ends that socket. `AskServers` comes when the list is older
    than 5 s at a miss, or after a round with no answer.

- [x] **Step 1:** Failing tests, including Review Focus 1–5:
  - `names_are_normalized_or_refused`;
  - `localhost_and_dotted_quads_answer_at_once`;
  - `reply_must_match_query`; `random_replies_never_panic` (10 000 seeded inputs, three
    kinds, as `crates/sumi-proto/src/tests.rs` does);
  - `pointer_loops_and_forward_pointers_drop`; `cname_chain_is_followed_and_bounded`;
  - `silent_server_times_out_in_bounds`; `no_server_is_unavailable`;
    `late_reply_is_dropped`;
  - `query_limits_hold`; `client_gone_frees_its_queries`; `each_try_has_a_fresh_id`;
    `servers_capped_at_three`;
  - `hosts_reread_and_bad_lines_skipped` (the resolver is handed the current `Hosts`; Task 4
    rereads the file);
  - `cache_respects_ttl_and_negative_answers`; `unrelated_records_never_cached`;
  - `netd_gone_fails_pending_queries`.
- [x] **Step 2:** Implement and pass
  (`cargo test --manifest-path user-std/Cargo.toml -p dnsd --lib`). Add **NET9** to
  `docs/invariants.md` (status: host-tested; tested in the guest since Task 9). **Full** tier.

### Task 4: `dnsd` comes up

**Files:**
- Create `user-std/dnsd/src/{main.rs, program.rs}`.
- Modify:
  - `xtask/src/user.rs`: `PROGRAMS` gains `dnsd` (`services/dnsd`, `In::Sessions`), and the
    second-stage service lists in its tests;
  - `user/conf/services-system.conf`, `user/testconf/login-system.conf`,
    `user/testconf/desktop-system.conf`: a `[service dnsd]` after `netd`;
  - `crates/sumi-config/src/session_view.rs` (`KEEP` and `OPTIONAL` gain `/svc/dns`) and
    `user/init/src/graphical.rs`'s list, with their tests.

**The service:**
```
[service dnsd]
parent = init
program = /sys/services/dnsd
restart = always
ns = /boot /etc /svc/net
publish = /svc/dns
limits = frames:2048 max_priority:16
```

**The program:** a port loop over the `/svc/dns` server end, each client connection, each
query socket's `UdpSocket::handle()` and the resolver's next wake. Each `Open` is one
`UdpSocket::bind(net, [0,0,0,0], 0, &mut None, …)` connected to `server:53`, so `netd` admits
only that peer; after each request on a socket the loop polls it with `recv_from` (Task 2).
`/etc/hosts` is read when its size or
modification time changed since the last lookup. Logs: `dnsd: serving /svc/dns`, and a line
per dropped reply limited as `netd`'s trouble lines are (8 per 10 s).

- [x] **Step 1:** Failing host tests in `sumi-config` and `xtask` for the new service, the
  session views and `PROGRAMS`.
- [x] **Step 2:** Implement; host tests; target compile check of `dnsd`. `dnsd`'s
  `frames:2048` enters the normal, desktop and login boots: `consoles_fit_the_memory` and the
  `ROOT_FRAMES` floors are checked here on the host and measured in Task 9 (V5). `appd`'s
  desktop terminal view gets neither `/svc/net` nor `/svc/dns` until R8 (milestone 4), which
  adds both. **Full** tier (boot order, config).

### Task 5: DNS servers by hand with DHCP

**Files:** Modify `user-std/netd/src/{conf.rs, iface.rs}` and their tests; spec §5.2 (the
format) and §6 (decision 1); the master plan's milestone 3 guest check; NET5's text if it lists
the forms.

**Interfaces:**
- `net0 = dhcp dns D …` (1–3 servers, the existing `dns_address` rule) takes the address,
  gateway and lease from DHCP and the DNS servers from the line; it may follow `down` and may
  be written with `fallback static …` after it. While on DHCP the line's servers are used; when
  the fallback applies, the fallback's. `NetConf::text` writes it back as read. `Iface.dns`
  reports the line's servers from the moment the setting applies, before a lease. A
  `Configure` with `Setting::Dhcp` (which has no `dns`) sets plain `dhcp`, dropping the
  line's servers; milestone 4's `net` may add a form that keeps them.
- `Iface` gains `driver_restarts: u32`: how many times `net0`'s driver came back since `netd`
  started (a `sumi-proto` change: the fixed-bytes test grows). Task 9's `netcheck` waits on it.

- [x] **Step 1:** Failing tests: `dhcp_with_dns_servers_parses_and_round_trips`,
  `lease_dns_is_replaced_by_the_lines`, `configure_dhcp_drops_the_lines_servers`,
  `driver_restarts_counts_reattach`.
- [x] **Step 2:** Implement; `netd` host tests. **Full** tier.

### Task 6: Remembered approvals name their target (R4)

**Files:** Modify `crates/sumi-policy/src/lib.rs` (`Remember`), `user-std/privd/src/lib.rs`
(`decide`, `granted`, the `net.listen` parser), their tests; the invariant that describes
`privd`'s remembering (find it by `remember` in `docs/invariants.md`) and spec §5.4's
milestone-2 sentence.

**Interfaces:** `Remember::grant(holder, action, target: Option<&str>, now_ns, &Rule)` and
`covers(holder, action, target: Option<&str>, now_ns)`. `privd` passes `Wanted::target()` for
`devices.restart`, `net.listen` and `net.configure`, and `None` for every other action
(decision 10). With a target, a remembered approval covers only the same action and target
(`devices.restart i8042` does not cover `rtc`; `net.listen tcp:8080` does not cover
`tcp:8081` or `udp:8080`); with `None`, as today. The `net.listen` parser refuses a port with
a leading zero, as `sumi-config` does.

- [x] **Step 1:** Failing tests: `remembered_approval_covers_only_its_target` (the three
  actions, and `run-as-root` still covered by action), `net_listen_refuses_leading_zeros`.
- [x] **Step 2:** Implement; `cargo test -p sumi-policy` and `privd`'s library tests.
  **Full** tier.

### Task 7: `handle_info` tells a job's id only with `READ` (R9)

**Files:** Modify `kernel/src/user/syscalls/handle.rs`, `crates/sumi-abi/src/lib.rs` (the
call's doc), `kernel/src/user/tests/procinfo.rs`, `user/testprogs/src/bin/procinfo_rules.rs`,
H9 in `docs/invariants.md`, spec §5.3.

**Interfaces:** for a job handle without `rights::READ`, `handle_info` writes `id: 0`; kind,
rights and peer are unchanged. Every other kind is unchanged. `init`'s use is unaffected (its
job handles carry `READ`).

- [x] **Step 1:** Failing tests: a ktest `handle_info_hides_a_job_id_without_read`, and new
  ring-3 checks numbered after the last `procinfo_rules` check (a job handle narrowed to
  `TRANSFER` reads `id == 0`, kind job; with `READ`, the job's id).
- [x] **Step 2:** Implement; kernel compile check for both architectures. The ktest runs in
  Task 9. **Full** tier.

### Task 8: A listening service ends when its grant dies (R6)

**Files:** Modify `crates/sumi-net/src/{lib.rs, tests.rs}`,
`crates/sumi-supervise/src/net_listen.rs` (its doc), NET4 in `docs/invariants.md`.

**Interfaces:** `sumi_net::grant_gone<K: Kernel>(k: &K, grant: Handle) -> bool` (the grant's
other end closed; `netd` has gone); a service adds the grant to its port with
`SIG_PEER_CLOSED` and exits with a nonzero code when it fires, so `restart = on-crash` or
`always` starts it again with fresh grants. `TcpListener::accept` already reads `Reset` once
`netd` is gone; the doc says so.

- [x] **Step 1:** Failing tests: `grant_gone_after_peer_closed`, `accept_after_netd_gone_is_reset`.
- [x] **Step 2:** Implement; `cargo test -p sumi-net`. NET4's sentence on stranded services
  says what is built: the helper and its host tests; no shipped service listens yet, and
  `netcheck` (Task 9) checks `!grant_gone` after it listens. **Full** tier.

### Task 9: The guest checks (only after the owner clears a guest run)

**Files:**
- Create `user/testprogs/src/bin/{dnsfake.rs, dnscheck.rs}`.
- Modify:
  - `user/testprogs/src/bin/netcheck.rs`: the restart step (R1);
  - `user/testconf/login-system.conf`: `[service dnsfake]` and `[service dnscheck]`
    (`parent = init`, `restart = never`; `dnsfake`: `ns = /boot /svc/net`; `dnscheck`:
    `ns = /boot /svc/net /svc/dns`);
  - `xtask/src/user.rs`: `PROGRAMS` entries for `dnsfake` and `dnscheck` (as `netcheck`'s);
  - `xtask/src/kura.rs` and `xtask/src/image.rs`: `Seed` gains `etc_files: Vec<(String,
    Vec<u8>)>`, filled only for the login ramdisk's images: `net.conf`
    (`net0 = dhcp dns 127.0.0.1`) and `hosts` (`10.0.2.100 echo.test`). `normal_seed` (the run
    disk, `kura-image`) leaves it empty;
  - `xtask/src/main.rs`: the steps below in `LOGIN_BOOT`, the fail lines, and frame floors
    measured as V5 says.

**`dnsfake`** binds UDP 127.0.0.1:53 and answers: `fake.test` → 10.0.2.77 (TTL 60);
`nx.test` → name error; `spoofed.test` → first a reply with the wrong id, then the right
reply with 10.0.2.78. It logs `dnsfake: ready` and one line per query.

`dnscheck` retries a lookup that reads `UNAVAILABLE` for up to 20 s (DHCP and `netd` may still
be coming up) and makes no TCP connection (the host echo behind `guestfwd` is one shared
stream, and `netcheck` uses it).

**x86 steps, at boot** (beside `netcheck`'s, in `LOGIN_BOOT`'s early part):
1. `dnsd: serving /svc/dns`; `dnsfake: ready`;
2. `dnscheck: localhost 127.0.0.1 ok`;
3. `dnscheck: echo.test 10.0.2.100 ok` (from `/etc/hosts`);
4. `dnscheck: fake.test 10.0.2.77 ok`;
5. `dnscheck: nx.test not found ok`;
6. `dnscheck: spoofed.test 10.0.2.78 ok` (the wrong-id reply was dropped);
7. `dnscheck: done`.

**R1, x86 only, after `test logged in on 2 (session 1)`:** `netcheck`, after its other steps,
logs `netcheck: transfer started` and echoes data through 10.0.2.100:7, checking every byte,
until `Net::status` shows `net0`'s `driver_restarts` grown (polled every 500 ms, at most 240 s),
then 2 s more. The steps, copying `LOGIN_ADMIN_BOOT`'s guards: bring console 2 to the front;
`Type("devctl restart virtio-net\n")`; wait for `dispd`'s "prompt on 2"; `Secret` the password
(the `Forbid` on it stays); `Expect` `devices.restart virtio-net for test: granted (password)`;
`Await { tag: "checker", text: "devctl  restarted virtio-net" }`; then
`netcheck: driver restart mid-transfer ok`; then `netcheck: done`, which moves here from the
early `NETCHECK` steps (`netcheck: transfer started` is a `Seen` step there, as it is logged at
boot). R1 can take up to 240 s inside `LOGIN_BOOT_TIMEOUT` (300 s); that fits because it comes
right after the first login, and the timeout is raised if TCG proves slower.

**ARM** (no card, as `NETCHECK_NO_CARD`): steps 1–3, then `dnscheck: no DNS server ok`
(`UNAVAILABLE` after its 20 s), then `dnscheck: done`; no R1 step. In every other boot of the
login image (`LOGIN_ADMIN_BOOT`, the Doom boot) `dnscheck` runs unchecked, and its fail lines
count only in the x86 login boot, recorded as by design.

Also run here: Task 7's ktest and ring-3 checks, and both architectures' boots.

- [x] Ask the owner for a guest run first. **Full** tier (one commit with the config and
  image).

### Task 10: Milestone 3 close

- [x] The fix wave for every deferred minor; the follow-ups updated (settled and left, with
  reasons); NET9's status; the invariants' As-of line; spec §8's status for milestone 3; the
  documentation impact assessed as AGENTS.md asks (`docs/README.md`'s audiences); then
  milestone 4's plan.
