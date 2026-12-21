# Phase 11 milestone 2: `netd` — implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A network stack service, `netd`, that runs smoltcp over `/dev/net0`, gets an address by DHCP, and serves TCP, UDP and echo sockets as handles to every program whose view holds `/svc/net`. Listening outside loopback and changing settings need grants.

**Architecture:** `netd` is a single-threaded `std` service in the second stage (`services-system.conf`). It is the only client of the `virtio-net` driver (NET1). Each socket is a control channel plus, for TCP, two one-way kernel streams. The client creates and pays for all of them (spec §5.3). `netd`'s decisions live in a host-tested library (`user-std/netd/src/lib.rs` and its modules, as `privd`'s do). The program's port loop (`program.rs`) only moves bytes and calls those decisions. Clients use one crate, `crates/sumi-net` (`no_std` + `alloc`), which later becomes `std`'s fifth Sumi crate (milestone 5). Grants follow `devd`'s restart grant: `/admin/net`, which only `privd`'s view keeps, issues grant channels, and `privd` gains two actions.

**Tech Stack:** Rust: `std` (pinned nightly plus the overlay) for `netd`, `no_std` for `sumi-net` and the kernel. smoltcp 0.14.0, vendored (owner-approved fetch, 2026-12-20). QEMU slirp.

**Spec:** `docs/superpowers/specs/2026-12-19-sumi-phase11-networking-design.md` §5.2–§5.4, §6, §7 (NET4–NET8). Milestone 1's plan: `2026-12-19-sumi-phase11-networking.md`. Open items: `2026-12-19-sumi-phase11-followups.md`.

**Decisions this plan makes** (the spec leaves these to the builder; each is marked *[plan]* where used):
1. **`stream_info`, a new read-only system call** (Task 2). The spec requires `netd` to check that the two stream ends it is handed are of two different streams, with exact rights. Today no call says which object a handle names. `stream_info(handle) → { id, end, flags, rights }` answers for streams only. It reveals the stream's identity (a counter, never an address), which end the handle is, whether the stream is one-way, and the handle's rights. Fuchsia's `zx_object_get_info(ZX_INFO_HANDLE_BASIC)` gives the same facts (koid, related koid, rights). Cost if wrong: one call more in the ABI.
2. **One-way streams have a fixed direction.** With `STREAM_ONE_WAY`, end 0 is the write end and end 1 the read end. They are created with exactly `WRITE|WAIT|DUPLICATE|TRANSFER` and `READ|WAIT|DUPLICATE|TRANSFER`, and only end 1's ring exists. A write into end 1 is `AccessDenied` (no right), exactly as for a narrowed pipe end.
3. **Protocol ordinals:** sockets `0x1700`–`0x173f`, socket events `0x1740`–`0x175f`, `/admin/net` and grants `0x1780`–`0x17bf`.
4. **Numbers:**
   - Per app: 64 sockets and 4 MiB of socket buffers.
   - In total: 512 sockets.
   - TCP buffers: 32 KiB each way by default, settable between 4 KiB and 256 KiB within the app's allowance.
   - UDP buffers: 16 KiB each way.
   - UDP peer set: the 64 most recent peers.
   - Frame pool: 64 slots of 2048 bytes (32 receive, 32 transmit).
   - Listen backlog: at most 32.
5. **`net_listen` is for `init`'s direct children only, delivered as start-up handles named `net_listen`, `net_listen:1`, ….** `/admin/net` mints any grant for any app, takes `Configure` and lists every socket, so it is standing authority. Only `privd`'s view keeps it, and `init`'s, implicitly: `init`'s view holds everything. `sumi-config` gains a `check_keeps` rule that refuses any other keep, as it does for `/admin/kurafs`. `init` asks for the grants for the child it starts **after `job_create` and before the spawn**: the grant needs the child's app id, which is the new job's id (its held job's for a `keep_reserve` node), and `init` reads it with the kernel's `handle_info(job).id` (invariant H9). Each grant channel is a start handle of its own, named `net_listen`, `net_listen:1`, ... in config order; a grant it cannot get within 10 s fails the start before anything runs. This follows `storage`'s pattern, which is also `init`-only, so no supervisor gains new authority. (History: no call gave a job's id from its handle at first, so Task 9 was built reading the app with `process_info(job, pid)` after the spawn and writing every grant as one message on one start channel, killing the child on failure. The owner's ruling of 2026-12-20 added `handle_info` and replaced that workaround with this flow.)
6. **Status for `net`/`ifconfig`** (milestone 4) is a `Status` request on a plain `/svc/net` connection: interfaces, addresses, lease, routes, DNS servers, counters. The every-app socket list needs `/admin/net`; no grant lists them (§5.4).

## Global Constraints

- Work only in `.worktrees/phase11-net` on `claude/phase11-net`. Never touch other sessions' branches. Merge and push only on the owner's word.
- **No `cargo xtask` until the owner clears a guest run.** Host checks are `cargo test -p <crate>`, or `cargo test --manifest-path user-std/Cargo.toml -p <crate> --lib`; never `--workspace`. Target code is compile-checked:
  - `cargo check --target x86_64-unknown-none --target-dir target/check-net -p <package>` (`RUSTFLAGS="-C code-model=small"`) for `no_std` programs;
  - the kernel with its own build flags, as `cargo xtask` does, via a compile check only.
- Subagents use opus or sonnet, never fable. Commit messages carry no model identifiers.
- Only Critical or Important review findings block a task. Minors go to Task 11's fix wave.
- Every commit passes the AGENTS.md tier its diff calls for. Tasks 2, 3, 5, 6, 7, 8 and 9 are **Full** (kernel ABI, `sumi-proto`, boot order, security and grants).
- `docs/invariants.md` is updated in the task that builds each rule, and each entry stands on its own.
- No uid-0 checks. `netd` decides by the handle a request arrives on (NET5).
- Never run `cargo fmt` on existing crates (their files are not rustfmt-clean). Format new files only.
- smoltcp stays byte for byte; every change to it is listed in `third_party/smoltcp/SUMI.md`. The plan expects none.

## Review Focus

1. **A client that never reads.**
   - The client's receive stream fills. Expected: that socket's TCP window closes, other sockets and the loop go on, and the client's job alone holds the memory (NET6).
   - The client never drains its control channel. Expected: an `Error` event that cannot be queued is retried after `ShouldWait` or on the one-second backoff, and the stream ends stay open until it is queued.
   - Test: `full_rx_stream_closes_the_window` and `error_event_waits_for_room` (Task 7).
2. **A client that hands `netd` crafted handles.**
   - Two ends of the same stream, a two-way stream, the wrong end, missing `WAIT`, or a channel where a stream belongs: each is refused with `INVALID` before anything is kept.
   - Test: `connect_refuses_bad_stream_ends` (Task 5, the decision) and `stream_ends_held_twice_are_refused` (Task 7), plus `stream_info` ktests (Task 2).
3. **An app that opens sockets until something gives.**
   - Socket 65 of one app is `NO_MEMORY`, and another app still opens its first.
   - Total 513 is `BUSY`.
   - Buffer sizes past the app's 4 MiB are refused or clamped.
   - Test: `per_app_limits_hold` (Task 5).
4. **Listening where the outside can reach.**
   - Bind on 0.0.0.0 or on `net0`'s address without a grant is `ACCESS_DENIED`. 127.0.0.1 is free.
   - A grant for tcp:8080 does not allow tcp:8081 or udp:8080.
   - A UDP socket without a grant drops datagrams from peers it never sent to, and drops the 65th-oldest peer's late reply.
   - Test: `bind_needs_a_grant_outside_loopback` and `udp_peer_set_evicts_the_oldest` (Task 5).
5. **The driver restarting under traffic.**
   - Expected: `netd` sees the channel close, opens `/dev/net0` again with a fresh pool (never the old one: DMA quarantine), keeps every smoltcp socket, and TCP retransmits.
   - Test: `driver_restart_takes_a_fresh_pool` (Task 6). The guest check's restart step (Task 10) was left out when it was built (see Task 10); it waits for the owner's ruling.

---

### Task 1: Vendor smoltcp 0.14.0

**Files:**
- Create: `third_party/smoltcp/` (the crate as published, byte for byte: done in the worktree, unstaged), `third_party/smoltcp/SUMI.md`.
- Modify: `.gitattributes` (`third_party/smoltcp/** -text`, as crossterm's), `docs/invariants.md` (new **T10**).

**Interfaces:** Produces the path dependency `smoltcp = { path = "../../third_party/smoltcp", default-features = false, features = ["alloc", "medium-ethernet", "proto-ipv4", "proto-dhcpv4", "socket-tcp", "socket-udp", "socket-icmp", "socket-dhcpv4"] }` for `user-std/netd`.

- [ ] **Step 1:** Commit the published crate alone, byte for byte (`diff -r` against `.superpowers/fetched/smoltcp-0.14.0-dl/smoltcp-0.14.0` prints nothing). This is the vendor commit `SUMI.md` names.
- [ ] **Step 2:** In a second commit, add `SUMI.md`, written like `third_party/crossterm/SUMI.md`:
  - what it is and its licence (0BSD);
  - upstream `https://github.com/smoltcp-rs/smoltcp`, crate 0.14.0, commit `cbfe05f835cfc75bf781addc1c0eb2e1a0df1ea3` (from `.cargo_vcs_info.json`), and the crate's sha256 `b6f8b28a…0f`;
  - the vendor commit;
  - the check (`git diff <vendor commit> -- third_party/smoltcp` shows only `SUMI.md`);
  - the features `netd` builds with;
  - its build script (`build.rs` reads `SMOLTCP_*` variables; `netd` sets none);
  - its registry dependencies `managed 0.8.0`, `heapless 0.9.4`, `hash32 0.3.1`, `bitflags 1`, `byteorder 1`, `cfg-if 1`;
  - "Sumi's changes: none".
- [ ] **Step 3:** Add **T10** to `docs/invariants.md` §15's neighbours (the T-group), modelled on T7: "smoltcp is pinned to one release, vendored byte for byte, and every change to it is written down." It names the check, says it is by hand, and has status **convention**.
- [ ] **Step 4:** Check that a scratch crate with the feature set above builds on the host (`cargo check`). Review tier: **Standard** (vendored code, no behaviour yet).

### Task 2: One-way streams and `stream_info` (kernel)

**Files:**
- Modify:
  - `crates/sumi-abi/src/lib.rs`: `STREAM_ONE_WAY: u64 = 1`, `SYS_STREAM_INFO: u64 = 81` (80 at first; renumbered when the branch was rebased onto main, whose phase 9.11 K1 took 80 for `process_image`), `#[repr(C)] pub struct StreamInfo { pub id: u64, pub end: u32, pub flags: u32, pub rights: u32, pub reserved: u32 }`, the `stream_create` doc, and the number tests `stream_numbers_are_stable` and the syscall list;
  - `kernel/src/object/stream.rs`: an optional ring (`rings: [Option<Ring>; 2]`), `create(job, one_way)`, the headroom for one ring, the signals of a one-way stream, and an id from a global counter;
  - `kernel/src/user/syscalls/stream.rs`: `stream_create` accepts the bit, `stream_info`;
  - `kernel/src/user/syscalls/mod.rs`: dispatch and the unit check;
  - `user/sumi-sys/src/lib.rs`: `stream_create_one_way() -> Result<(Handle, Handle), Error>` and `stream_info(h) -> Result<StreamInfo, Error>`;
  - `user/testprogs/src/bin/stream_rules.rs`: new checks;
  - `docs/invariants.md`: C6 and a new **C7** for `stream_info`.

**Interfaces:**
- `stream_create(flags, out)`:
  - flags `0`: as today;
  - flags `STREAM_ONE_WAY`: end 0 holds `WRITE|WAIT|DUPLICATE|TRANSFER`, end 1 holds `READ|WAIT|DUPLICATE|TRANSFER`, and one ring of `STREAM_CAPACITY` is charged to the creator;
  - any other bit: `Invalid`.
- `stream_info(handle, out: *mut StreamInfo)`:
  - `BadHandle`, then `WrongType` (not a stream end), then `Fault`;
  - needs no right [plan]. It reveals only the handle's own rights and the stream's id, so holding the handle is enough. `job_info` asks `READ` because it reveals a job's figures; WAIT is not asked because a narrowed end without it must still be checkable;
  - `id` is unique for the kernel's life (never reused), equal for both ends of one stream;
  - `end` is 0 or 1; `flags` is the creation flags; `rights` is this handle's rights.

- [ ] **Step 1: ktests (failing first)** in `kernel/src/object/stream.rs`:
  - `one_way_stream_charges_one_ring`: the kernel bytes held are at least before + `STREAM_CAPACITY` and below before + 2×`STREAM_CAPACITY`;
  - `one_way_stream_moves_bytes_one_way`: write on end 0 and read on end 1 in order; end 1 is never `WRITABLE`; end 0 is never `READABLE`;
  - `one_way_eof_when_writer_gone`: drop end 0, and end 1 reads end of input after the bytes;
  - `stream_ids_differ_and_match`: two streams have different ids, both ends of one have the same.
- [ ] **Step 2: ring-3 checks** in `stream_rules.rs`:
  - `stream_create_raw(2, out) == Invalid`;
  - a one-way pair's rights from `stream_info` equal the two sets above;
  - `stream_write` on end 1 is `AccessDenied`;
  - `stream_info` on a channel is `WrongType`, and on a closed handle `BadHandle`.
- [ ] **Step 3:** Implement. Signals for a one-way stream:
  - end 0: `WRITABLE` while the ring has room, `PEER_CLOSED` when end 1 is gone;
  - end 1: `READABLE` while bytes wait, `PEER_CLOSED` when end 0 is gone.
- [ ] **Step 4:** Update C6 (a one-way stream holds one ring; the creator pays for it; its ends' rights are fixed at creation) and add the `stream_info` entry (what it reveals and why it needs no right). Compile-check the kernel and `testprogs`; run `cargo test -p sumi-abi`. The ktests and `stream_rules` run in the first guest run (Task 10). **Full** tier.

### Task 3: The socket protocol (`sumi-proto::net`)

**Files:** Create `crates/sumi-proto/src/net.rs`. Modify `crates/sumi-proto/src/lib.rs` and `crates/sumi-proto/src/tests.rs`.

**Interfaces** (all in `sumi_proto::net`; codec style as `netdev.rs`; addresses as `Ipv4 = [u8; 4]`):
- `NODE: &str = "net"` (the service's node, `/svc/net`); `ADMIN_NODE: &str = "admin"`.
- Requests on a plain connection:
  - `SOCKET = 0x1700`: `Socket { kind: Kind }`, `HANDLES = 1` (the control channel's server end). `Kind` is `TcpStream = 1 | TcpListener = 2 | Udp = 3 | Echo = 4`.
  - `STATUS = 0x1701`: `Status {}`, answered by `StatusReply { interfaces: Vec<Iface> }`, where `Iface { name: String /* ≤15 */, mac: [u8; 6], up: bool, addr: Option<(Ipv4, u8)>, gateway: Option<Ipv4>, dns: Vec<Ipv4> /* ≤3 */, dhcp: bool, lease_s: u32, rx_frames: u64, tx_frames: u64, rx_dropped: u64 }`.
- Requests on a socket's control channel:
  - `CONNECT = 0x1710`: `Connect { addr: Ipv4, port: u16 }`. For TCP it carries `HANDLES = 2`: the write end of the client's receive stream (`netd` writes) and the read end of its send stream (`netd` reads). For UDP it carries none.
  - `BIND = 0x1711`: `Bind { addr: Ipv4, port: u16 }`, with 0 or 1 handle (`MAX_HANDLES = 1`): a listen grant's client end, which `netd` recognises by `handle_info` and hands back in the reply, on `OK` and on every refusal (`REPLY_HANDLES = 1`; Task 8 as reworked after the owner's 2026-12-20 ruling).
  - `LISTEN = 0x1712`: `Listen { backlog: u16 }`.
  - `ACCEPT = 0x1713`: `Accept {}` with 3 handles (the new socket's control server end, its receive stream's write end, its send stream's read end); the reply is `Accepted { addr, port }`.
  - `SEND_TO = 0x1714`: `SendTo { addr, port, bytes: Vec<u8> /* ≤ 65507 */ }`.
  - `ECHO = 0x1715`: `Echo { addr, id: u16, seq: u16, payload: Vec<u8> /* ≤ 1472 */ }`.
  - `LOCAL_ADDR = 0x1716` and `PEER_ADDR = 0x1717`: replies `Addr { addr, port }`.
  - `SET_OPTION = 0x1718`: `SetOption { option: Opt, value: u32 }`. `Opt` is `NoDelay = 1 | KeepAliveS = 2 | Ttl = 3 | RecvBuffer = 4 | SendBuffer = 5`.
  - `SHUTDOWN = 0x1719`: `Shutdown { how: u8 /* 1 read, 2 write, 3 both */ }`.
- Events on a control channel (txid 0):
  - `RECEIVED = 0x1740`: `Received { addr, port, bytes }` (UDP);
  - `ECHO_REPLY = 0x1741`: `EchoReply { addr, id, seq, payload, rtt_us: u32 }`;
  - `ERROR = 0x1742`: `Error { kind: ErrKind }`, where `ErrKind` is `Reset = 1 | Refused = 2 | TimedOut = 3 | Unreachable = 4`;
  - `CONNECTED = 0x1743`: `Connected {}` (a TCP connect completed).
- `/admin/net` (`0x1780`):
  - `GRANT = 0x1780`: `Grant { action: Action, app: u64 }`. `Action` is `Listen { proto: Proto, port: u16 } | Configure { iface: String }`; `Proto` is `Tcp = 1 | Udp = 2`. The reply is OK with 1 handle (the grant channel).
  - `CONFIGURE = 0x1781`: `Configure { iface, setting: Setting }`. `Setting` is `Dhcp | Static { addr, prefix, gateway: Option<Ipv4>, dns: Vec<Ipv4> } | Up | Down`. It is accepted on `/admin/net` and on a configure grant for that interface.
  - `SOCKETS = 0x1782`: `Sockets {}`, answered by `SocketList { sockets: Vec<SocketRow> }`, where `SocketRow { app: u64, kind, local: (Ipv4, u16), peer: Option<(Ipv4, u16)>, state: u8 }`. A plain connection gets its own app's rows only.

- [ ] **Step 1:** Write the failing tests:
  - `net_round_trips` for every message;
  - `net_bounds_are_enforced`: a 16-byte interface name, 4 DNS servers, a 65508-byte `SendTo`, a 1473-byte echo payload and a backlog of 33 are refused on decode and on encode;
  - `net_ordinals_are_unique`: no clash with any other module's ordinals (extend the existing uniqueness test).
- [ ] **Step 2:** Implement and pass. **Full** tier.

### Task 4: `crates/sumi-net`, the client

**Files:** Create `crates/sumi-net/{Cargo.toml, src/lib.rs, src/socket.rs, src/tests.rs}`. Modify the root `Cargo.toml` (members and default-members).

**Interfaces:**
- `no_std` + `alloc`. It depends on `sumi-proto`, plus `sumi-sys` on `target_os` none/sumi; the host tests use a fake `Kernel` trait.
- `pub trait Kernel`: the handful of calls the client makes (`channel_create`, `stream_create_one_way`, `call`, `close`, `wait_one`), implemented for the real `sumi-sys` behind `cfg(not(test))`.
- The API:
  - `Net::open(view) -> Result<Net, Status>`;
  - `TcpStream::connect(&Net, addr, port, deadline) -> Result<TcpStream, NetError>`, where `TcpStream { control, rx, tx, state: Arc<ErrorState> }`;
  - `TcpListener::bind(&Net, addr, port, grant: Option<Handle>)`, `.listen(backlog)`, `.accept(deadline)`;
  - `UdpSocket::bind / send_to / recv_from / connect`;
  - `Echo::open / send / recv`;
  - `Net::status()`.
- `NetError` maps `Error` events to `Reset | Refused | TimedOut | Unreachable`, statuses to `AccessDenied | NoMemory | Busy | Invalid`, and end of input to a clean end (spec §5.3's error state: events drained into one state per socket, apart from replies).

- [ ] **Step 1:** Failing host tests against the fake kernel:
  - `connect_sends_two_one_way_ends`: the right ends go, and the client keeps the others;
  - `error_event_becomes_reset_at_eof`;
  - `clean_eof_without_event`;
  - `replies_and_events_are_kept_apart`;
  - `netd_gone_is_reset`: the control channel is peer-closed before end of input, with no event. That is `Reset`, and only a socket whose control channel still stands reads a clean end.
- [ ] **Step 2:** Implement. Target compile check for `x86_64-unknown-none`. **Standard** tier.

### Task 5: `netd`'s decisions (host-tested library)

**Files:** Create `user-std/netd/{Cargo.toml, src/lib.rs, src/sys.rs, src/conf.rs, src/limits.rs, src/ports.rs, src/peers.rs, src/access.rs, src/ends.rs, src/tests.rs}`. Modify `user-std/Cargo.toml` (members and default-members).

**The seam** *[plan]*: every module that touches a handle (`device`, `iface`, `sockets`, `tcp`, `udp`, `echo`, from Tasks 6–7) is a library module over one trait, `sys::Sys`: `stream_read`, `stream_write`, `channel_write`, `close`, the pool's bytes, and `now`. `program.rs` implements it over `sumi_rt`, and the host tests use `sys::Fake`. The library never calls the kernel itself, as `privd`'s library does not.

**Interfaces:**
- `conf::parse(text) -> Result<NetConf, ConfError>` reads `/etc/net.conf` lines `net0 = dhcp` | `net0 = static A.B.C.D/N [gateway G] [dns D …≤3]` | `net0 = dhcp fallback static …`, each optionally with `down` before the setting (`net0 = down dhcp`: marked down; Task 8 fix round, spec §5.6); a `#` starts a comment, and unknown keys are errors with line numbers. With no file the default is `net0 = dhcp`.
- `limits::Ledger`: `open(app) -> Result<SocketId, Status>` (64 per app → `NO_MEMORY`; 512 total → `BUSY`), `close(id)`, and `charge_buffers(app, bytes) -> Result<(), Status>` within 4 MiB.
- `ports::Ephemeral::new(seed)`: `next(in_use: impl Fn(u16) -> bool) -> Option<u16>` over 49152–65535 from a random start.
- `peers::PeerSet` (64, oldest evicted): `sent_to(addr, port)`, `admits(addr, port) -> bool`, `connect(addr, port)` (narrows to one peer).
- `access::may_bind(addr, port, proto, iface_addrs, grant: Option<&ListenGrant>) -> Result<(), Status>`:
  - 127.0.0.0/8: always allowed;
  - 0.0.0.0 or an interface address: only with a grant for exactly that protocol and port;
  - anything else: `INVALID`.
- `ends::Held`: the stream ids `netd` holds now. `admit(&[StreamInfo]) -> Result<(), Status>` refuses `INVALID` for any id already held, by any socket, so a client cannot join one socket's receive stream to another's send stream and make `netd` relay bytes in a loop (NET6). It is used for `Connect` and `Accept` alike; `release(id)` runs when a socket closes its end.
- `ends::check_tcp_ends(rx: &StreamInfo, tx: &StreamInfo) -> Result<(), Status>`: both one-way; ids differ; `rx.end == 0` with `WRITE|WAIT`; `tx.end == 1` with `READ|WAIT`; no other right beyond `DUPLICATE|TRANSFER`.

- [ ] **Step 1:** Failing tests:
  - `conf_parses_the_three_forms_and_refuses_the_rest`;
  - `per_app_limits_hold` (Review Focus 3);
  - `ephemeral_ports_skip_used_and_wrap`;
  - `udp_peer_set_evicts_the_oldest` (Review Focus 4: the 65th peer evicts the first, whose late reply is then refused);
  - `bind_needs_a_grant_outside_loopback` (Review Focus 4);
  - `connect_refuses_bad_stream_ends` (Review Focus 2: same id, two-way, swapped ends, missing `WAIT`, an extra `READ` on the write end);
  - `stream_ends_held_twice_are_refused`: a stream id already held by another socket, through `Connect` or `Accept`, is refused, and is admitted again once released.
- [ ] **Step 2:** Implement and pass (`cargo test --manifest-path user-std/Cargo.toml -p netd --lib`). **Full** tier (the access rules, NET4–NET5).

### Task 6: `netd` comes up: device, interfaces, DHCP, status

**Files:**
- Create: `user-std/netd/src/{main.rs, program.rs, device.rs, iface.rs}`.
- Modify:
  - `crates/sumi-config/src/lib.rs`: the `ns_optional` allowance below;
  - `user/conf/services-system.conf`, `user/testconf/login-system.conf`, `user/testconf/desktop-system.conf`: a `[service netd]` after `accountd` and **before `privd`** *[plan]*. A view keeps only what is bound when it is made, so `privd`'s view must find `/admin/net` already published. `netd` needs `/etc` (Kura's, as `accountd`'s does) and nothing `privd` serves;
  - `xtask/src/user.rs`: a `Program` (`Where::Sys`, `"services/netd"`, `In::Sessions`), and the hard-coded service lists in its tests;
  - `crates/sumi-config/src/tests.rs`: `shipped_two_stages_check`'s roots and program arm, the `kurafsd`-first order check, and NET1's holder tests (now with a real `netd`);
  - `docs/hierarchy.md`: `/svc/net`, `/admin/net`;
  - `docs/invariants.md`: NET7 (driver restart).

**Interfaces:**
- The config section:
  ```
  [service netd]
  parent = init
  program = /sys/services/netd
  restart = always
  ns = /boot /etc /dev/net0
  ns_optional = /dev/net0
  publish = /svc/net admin:/admin/net
  limits = frames:12288 max_priority:16 reserve_frames:2048 reserve_kernel_bytes:1M
  ```
  `parent = init` is the plan's reading *[plan]*: the spec puts `netd` in the second stage and names no parent. As built it is required: `net_listen` needs `netd`, an earlier direct child of `init`, publishing `/admin/net` (Task 9).
- `/dev/net0` is an optional keep *[plan]*. On ARM (no card yet), or if the driver never binds, `netd` starts after the keep wait with no device, logs `netd: no network device`, and still serves `lo`, `/svc/net` and `/admin/net`. `ns_optional` is the rescue stage's alone today (`Config::check` and `two_stage` refuse it elsewhere; each optional path must also be in `ns`). Task 6 allows it outside the rescue stage in exactly one case: the node `netd` (`NET_HOLDER`) naming exactly `/dev/net0` (`RAW_NET`). This mirrors the rescue `kurafsd`'s narrow allowance for `EXPORT_DISK`.
  - **Its costs** *[plan; owner to check]*:
    - Every boot with no card (ARM today) waits the keep wait, 5 s (`KEEP_WAIT_NS`), before `netd` starts, and so before `privd` and the consoles. Giving ARM a card (follow-ups) removes this.
    - On x86, a driver that binds later than that wait leaves `netd` without a device until `netd` restarts. Stage 2 starts only after `kurafsd` has mounted from `/dev/blk0`, so `devd` has long bound its PCI drivers by then. The risk is a driver failing its first bind.
  - **Recovery:** `netd` started without the device logs `netd: no network device` once, and serves `lo`. It exits with a restart (its `restart = always`) on a `Configure { Up }` for `net0`, after taking `net0`'s `down` mark out of `/etc/net.conf` and replying `OK` (a failed save is answered `UNAVAILABLE` and `netd` goes on), so `ifconfig net0 up` (milestone 4) brings the network back once the card is there. Tests:
  - `netd_may_keep_net0_optionally`;
  - `ns_optional_elsewhere_is_still_refused`: another node, or `netd` with another path, outside rescue;
  - NET1 (`check_raw_net`) unchanged, since the path is also in `ns`.
- `device::NetDevice` implements `smoltcp::phy::Device` over the frame protocol. It owns the 64-slot pool, re-posts receive slots, counts transmit slots, and turns `Link` events into interface state. `device::reopen()` makes a fresh pool after a driver restart, never the old one (Review Focus 5).
- `iface::Stack`: `net0` (with DHCP, or static from `NetConf`, the fallback after 10 s) and `lo`. `Stack::status() -> StatusReply`.
- `netd` logs:
  - `netd: net0 up, mac <mac>`;
  - `netd: net0 lease 10.0.2.15/24 gateway 10.0.2.2 dns 10.0.2.3 (<n> s)`;
  - `netd: net0 lease lost`;
  - `netd: driver gone; reopening /dev/net0`.

- [ ] **Step 1:** Failing host tests in `device.rs` against a fake frame channel:
  - `rx_slots_are_reposted_after_delivery`;
  - `tx_waits_for_free_slots`;
  - `driver_restart_takes_a_fresh_pool` (Review Focus 5);
  - `static_fallback_after_10s` (in `iface.rs`, with a fake clock).
- [ ] **Step 2:** Implement the port loop:
  - keys for the driver channel, the lifecycle (`STOP`), a timer for smoltcp's `poll_delay`, and the `Server` (`sumi_rt::serve`) for `/svc/net` and `/admin/net`;
  - each turn: drain the driver's events into the device, `iface.poll(now)`, move socket bytes (Task 7), transmit, re-arm.
- [ ] **Step 3:** Config, xtask and sumi-config tests. Check that the shipped views still keep `/dev/net0` only in `netd`'s view; `check_raw_net` already enforces this.
- [ ] **Step 4:** Compile-check `netd` for `x86_64-unknown-sumi` the way xtask builds user-std (the `std_toolchain` command, run by hand, not through `cargo xtask`), and run the host tests. **Full** tier (boot order).

### Task 7: Sockets in `netd`

**Files:** Create `user-std/netd/src/{sockets.rs, tcp.rs, udp.rs, echo.rs}`. Modify `program.rs`, `crates/sumi-config/src/session_view.rs` (`/svc/net` in `OPTIONAL`: kept when bound, as `/svc/privilege` is), `user/init/src/graphical.rs` (its list near line 150), `docs/invariants.md` (NET6, NET8).

**Interfaces:**
- `sockets::Table` maps a control channel key to a `Socket { app, kind, smol: SocketHandle, rx_w: Option<Handle>, tx_r: Option<Handle>, peers: PeerSet, pending_error: Option<ErrKind>, backoff_until: Option<u64> }`.
- The pump, per TCP socket, each turn:
  - smoltcp `recv` → `stream_write(rx_w)` while it takes bytes; on `ShouldWait`, stop reading the socket, which closes the window (NET6);
  - `stream_read(tx_r)` → smoltcp `send` while it has room; the client's write end gone → `close()` (FIN) once drained;
  - peer FIN and every byte delivered → close `rx_w`;
  - reset, refusal or timeout → queue `Error` first, close the ends only once it is queued; retry after `ShouldWait` when the channel is writable again, or after `NoMemory` once a second; `PeerClosed` or any other error ends the socket.
- UDP:
  - `SendTo` is checked against the peer set and limits, then smoltcp `send_slice`;
  - a received datagram is admitted by `PeerSet` (or any sender with a listen grant), then sent as a `Received` event; an event that does not fit is dropped and counted.
- Echo: smoltcp ICMP socket bound to an id `netd` chooses; replies are matched by id and delivered as `EchoReply`. Echo is the only ICMP a client can send (NET8).

- [ ] **Step 1:** Failing tests (`sockets.rs` with a fake kernel, smoltcp over a loopback device in the test):
  - `full_rx_stream_closes_the_window` (Review Focus 1);
  - `error_event_waits_for_room` (Review Focus 1);
  - `fin_after_all_bytes`;
  - `loopback_tcp_round_trip`;
  - `udp_from_unknown_peer_is_dropped`;
  - `echo_reply_only_to_its_id`;
  - `no_listener_answers_rst` (NET4);
  - `wildcard_listener_serves_lo_and_net0`. A 0.0.0.0 listener is one smoltcp listening socket in each interface's socket set (`lo`, `net0`); a connection accepted on either is handed out by the same `Accept`.
- [ ] **Step 2:** Implement. Session views keep `/svc/net` (`session_view.rs`, init's graphical list), with their tests updated. **Full** tier.

### Task 8: Grants and `privd`'s actions

**Files:**
- Modify:
  - `user-std/netd/src/program.rs`: `/admin/net`'s `Grant`, `Configure` and `Sockets`; grant channels adopted per app (`Server::adopt`, as `devd`'s `serve_grants`);
  - `crates/sumi-proto/src/privilege.rs`: `NET_LISTEN = "net.listen"`, `NET_CONFIGURE = "net.configure"`;
  - `user-std/privd/src/{lib.rs, program.rs, tests.rs}`: `Wanted::NetListen { proto, port }` and `Wanted::NetConfigure { iface }`, their targets `tcp:8080` / `net0`, box words "allow listening on tcp port 8080" / "change the network settings of net0", `net_grant`, `NETD_PATH = "/admin/net"`, and the dispatch;
  - `user/conf/policy.conf`, `user/testconf/policy.conf`: `net.listen group=admin password=yes remember=5m`, `net.configure group=admin password=yes remember=5m`;
  - privd's `ns` in `services-system.conf` and the test copies: `/admin/net`;
  - `user/sumi-rt/src/privilege.rs`: no change (`request` is generic);
  - `docs/invariants.md`: NET4, NET5; privd's action list (near line 1335).

**Interfaces:**
- `Configure` also rewrites `/etc/net.conf` (written to a new file, then renamed), so a change lasts across restarts (spec §5.6): a new setting, and `Up`/`Down` as the line's `down` mark, which `netd` honours at its start. A `Configure` that changes nothing (`Dhcp` on DHCP, `Down` when down, `Up` when up) writes nothing. `netd` keeps `/etc` already.
- A grant is a channel `netd` serves (`Server::adopt`) and counts per app (`GRANTS_PER_APP` = 16, `BUSY` past it) until closed. **A listen grant travels in `Bind`** (owner's ruling of 2026-12-20, which added `handle_info`): sockets are made only on plain `/svc/net` connections, charged to the stamp's app; `Bind` carries 0 or 1 handle (`Bind::MAX_HANDLES = 1`). `netd` asks `handle_info` of it: it is a listen grant only if it is a channel end whose `peer` is the id of a grant server end `netd` holds (recorded with `handle_info` when the grant is served), and only for a socket of the grant's app (a grant is good only for the named app); anything else counts as no grant. Channel ends cannot be duplicated, so `netd` hands the handle back in the `Bind` reply, on `OK` and on every refusal (`Bind::REPLY_HANDLES = 1`), and closes it only if the reply can never be written. A socket bound with a grant keeps what it allowed for its life, so the grant is not used up and a listener outlives it. On a listen grant itself only `GetStatus` is taken (`Socket` is `ACCESS_DENIED`). A configure grant takes `Configure` for its interface only, and `GetStatus`. Anything else is `ACCESS_DENIED`. A plain connection's `Sockets` lists its own app's sockets, `/admin/net`'s every app's. `sumi-net`'s `bind` takes `&mut Option<Handle>`: it shows the grant in `Bind` and puts the handle it gets back into it, so the caller holds its grant afterwards on success and on refusal. (History: the first build of Task 8, before `handle_info`, made a listen grant a connection on which `Socket` was sent, since `netd` could not tell which channel a passed handle named; the ruling replaced that.)

- [ ] **Step 1:** Failing tests:
  - privd: `net_actions_parse_and_word`, `bad_net_targets_are_refused` (`tcp:0`, `tcp:70000`, `sctp:1`, an interface name over 15 bytes);
  - netd: `grant_is_for_one_action_and_app`, `configure_grant_is_for_its_interface`, `plain_connection_lists_only_its_app`; after the 2026-12-20 rework also `bind_shows_one_handle_and_hands_it_back`, `handed_back_grant_waits_with_its_reply`, `listen_grant_takes_only_get_status`, `listen_grant_is_recognised_by_its_peer_and_app`;
  - sumi-net: `bind_hands_over_the_grant`, `refused_bind_hands_the_grant_back`, `unsent_bind_leaves_the_grant_open`, `unanswered_bind_loses_the_grant`.
- [ ] **Step 2:** Implement. **Full** tier (permissions).

### Task 9: `net_listen` for services

**Files:** Modify `crates/sumi-config/src/{lib.rs, tests.rs}` (key `net_listen = tcp:N | udp:N`, several allowed (at most 8), services whose parent is `init` only, as `storage` is, and never in the rescue stage; `check_keeps`: no view but `privd`'s keeps `/admin/net`), `crates/sumi-supervise/src/net_listen.rs` (the requests, `after_grant`, the start handle names), `user/sumi-rt/src/supervise.rs`, `docs/invariants.md` (NET4's service half).

**The flow (before the spawn).** The grant names the child's app, which is its new job's id (its held job's for a `keep_reserve` node). After `job_create`, `init` reads it with `handle_info(job).id` (invariant H9), opens `/admin/net` once and keeps it (as the storage node, `Ctx::net_admin`; opened again once if `netd` restarted, as `storage_again` does for the storage node; `sumi-config` requires `netd`, an earlier direct child of `init`, to publish it, since any other publisher would be the one `init` asked), sends one `Grant { Listen { proto, port }, app }` per item in config order, and passes the grant channels as start handles named `net_listen`, `net_listen:1`, ... (`net_listen_name(i)`) in that order. The child takes them by name like any start handle and shows one to `sumi-net`'s `bind`. All of it waits at most `GRANT_WAIT_NS` = 10 s (as `STORAGE_WAIT_NS`) through `Ctx::wait`; a refused grant, a malformed reply, a gone `netd` or the bound running out closes what was received, is logged, and fails the start before the spawn, so the restart policy applies. Every start asks again, so a restart gets fresh grants: a new job and app, or for a `keep_reserve` node the same app in a new instance job; the old grant channels close with the old instance's handles. After a send or wait that failed, `init` closes its kept `/admin/net` connection, so a late reply never waits on it. If `netd` restarts, a running service's grants die with it and nothing grants them again until the service restarts (owner's call).

(History: the first build of Task 9, before `handle_info`, could read the app only with `process_info(job, pid)` after the spawn, so it passed one channel `net_listen`, wrote every grant on it as one message (`encode_grants`/`decode_grants`, `sumi_net::listen_grants`) and killed the child on failure. The owner's ruling of 2026-12-20 added `handle_info`, and that workaround was replaced by this flow.)

- [ ] **Step 1:** Failing tests:
  - sumi-config: `net_listen_parses`, `net_listen_only_below_init`, `admin_net_kept_only_by_privd`;
  - supervise: the grant request is encoded exactly once per configured port; a refused or absent grant fails the start (`after_grant`); the start handles are named `net_listen`, `net_listen:1`, ... in order (`grant_handles_are_named_in_order`);
  - sumi-config: `rescue_stage_refuses_net_listen`.
- [ ] **Step 2:** Implement. `netcheck` in `user/testconf/login-system.conf` uses it (Task 10). **Full** tier.

### Task 10: The `netcheck` guest check (only after the owner clears a guest run)

**Files:**
- Create: `user/testprogs/src/bin/netcheck.rs` (uses `sumi-net`).
- Modify:
  - `xtask/src/net.rs`: `hostfwd`/`guestfwd` for a check, and a host echo server thread bound to 127.0.0.1, reached as `10.0.2.100:7` through `guestfwd`;
  - `xtask/src/main.rs`: steps and the check's boot;
  - `user/testconf/login-system.conf`: a `[service netcheck]` (`parent = init`, `restart = never`, `ns = /boot /svc/net`, `net_listen = tcp:7070`). The login boot has `kurafsd`, `/etc` and `netd`. `user/testconf/services.conf` keeps `netraw` and its `raw_net` nodes; NET1 allows those only in a configuration without `netd`, so `netcheck` cannot live there. Its steps join the login boot's list.

**Steps** (all `Seen`), in this order:
1. `netd: net0 lease 10.0.2.15/24`;
2. `netcheck: ping 10.0.2.2 ok`;
3. `netcheck: loopback tcp ok`;
4. `netcheck: echo through 10.0.2.100:7 ok`;
5. `netcheck: bind 0.0.0.0:7071 refused`;
6. `netcheck: listen 0.0.0.0:7070 with grant ok`, then the host connects through `hostfwd` and gets the echo;
7. `netcheck: driver restart mid-transfer ok` (1 MiB through the host echo while `devd` restarts `virtio-net`);
8. `netcheck: done`.

As built (first guest run, 20 December 2026): step 7 is left out. Restarting the driver needs `/admin/devices`, and D6 keeps that node from every test program in the login configuration (`admin_devices_only_in_privds_view` refused it). Milestone 1's `netraw` covers a driver restart under a raw client in the services boot; `netd`'s side is host-tested (`driver_restart_takes_a_fresh_pool`, `driver_restart_keeps_net0`). The step waits for the owner's ruling: a one-time restart grant from `privd` (D6 allows a restart through one, A6), or a configuration without that rule. Step 6 prints `netcheck: echoed <n> bytes for the host` before `done`. `netcheck` runs in every boot of the login image (the Doom boot included); only the login boot has the forwards and checks it, so the others log a `netcheck: FAIL` line by design.

NET7's other half (a `netd` restart resets every socket) has no guest step here: nothing can restart `netd` for a test yet. Task 4's `netd_gone_is_reset` covers the client's side: control channel and streams peer-closed with no `Error` event read as `ConnectionReset`, not a clean end. The follow-ups record the guest step for milestone 4, where `ifconfig net0 up` restarts a `netd` that started without a device.

Also run here, for the first time, Task 2's ktests and `stream_rules`, and milestone 1's `netraw` and normal-boot steps.

- [ ] Ask the owner for a guest run first. **Standard** tier for the test code, **Full** for the config.

### Task 11: Milestone 2 close

- [ ] The fix wave for every deferred minor; the follow-ups file updated (settled and left, with reasons); the invariants' As-of line; the spec's §8 status for milestone 2; then milestone 3's plan.
