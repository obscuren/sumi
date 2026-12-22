# Phase 11 milestone 5: `std::net` — implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Status (22 December 2026):** all tasks are done: `f6b41250` (`stream_peek`), `4d53e3a9` (shared
sockets), `85270f80` (`std::net`), `1e111f7a` (`stdnet`), `712e637f` (`nc` and `fetch`) and
`4ad9f760` (the fix wave), then the documentation. The guest checks passed on x86 and aarch64 with
`4ad9f760`, and again with KuraFS stage 7 merged in (`aaa8a993`). What is left is in the
follow-ups file, under "Left by milestone 5". The checkboxes below were not ticked; the commits
and the follow-ups file are the record.

**Goal:** A Rust program uses `std::net` on Sumi as it does elsewhere: `TcpStream`,
`TcpListener`, `UdpSocket` and name lookup. `nc` and `fetch` are its first users. This closes
phase 11.

**Architecture:** `crates/sumi-net` becomes `std`'s fifth Sumi crate and stays the only socket
client. Its sockets become shareable between threads (`&self`, `Sync`), which `std` needs for
`try_clone` and `impl Read for &TcpStream`. The `std` backend is a thin layer over it: types,
timeouts, non-blocking mode and `io::Error`s. One kernel call, `stream_peek`, serves
`TcpStream::peek`.

**Tech Stack:** Rust: `no_std` + `alloc` for `sumi-net`, the pinned nightly's `std` with Sumi's
overlay, the kernel. No new dependency.

**Spec:** `docs/superpowers/specs/2026-12-19-sumi-phase11-networking-design.md` §1, §5.3, §5.4,
§5.6, §5.7, §8. Open items: `2026-12-19-sumi-phase11-followups.md`: "For milestone 5", and the
`std::net` and `end_verdict` notes left by milestone 2.

**Owner decisions that bind this plan:** `std::net` is phase 11's last milestone (D8). `nc` and
`fetch` move onto it, changing only the thin programs (21 December 2026). A kernel call is
preferred to a workaround (20 December 2026).

## Decisions this plan makes

1. **One client, shareable.** Every method of `sumi-net`'s `TcpStream`, `TcpListener`,
   `UdpSocket` and `Echo` takes `&self`, and the types are `Send + Sync`. `split()` and its four
   types go once `nc` has moved (Task 5).
2. **How threads share a control channel.** The socket's state (inbox, replies waited for, error
   state) is behind a futex lock in `sumi-net`. The channel is read only while that lock is held.
   At most one thread, the *waiter*, waits on the channel in the kernel; the others wait on a
   futex. While there is a waiter nobody else reads the channel, so no thread can take the message
   whose signal the waiter sleeps on. The waiter wakes the others after each message it sorts and
   when it leaves, so that one of them takes over.
3. **`stream_peek(h, ptr, len)`, syscall 83**: `stream_read` that leaves the bytes in the ring. A
   buffer in the client instead would let a reader sleep on an empty stream while its bytes sit in
   the buffer. Zircon has the same (`ZX_SOCKET_PEEK`). No branch uses 83 (checked 22 December
   2026).
4. **An `Accept` outlives a call that ran out of time.** The listener keeps every request it has
   sent and not seen answered, with its objects. Any thread in `accept` takes any answered one; a
   thread sends a new request only when fewer are outstanding than threads are waiting, checked
   again after every wake, and never more than `netd`'s 32 (`MAX_BACKLOG`): threads beyond that
   wait for an answer. So a
   non-blocking `accept` works, a connection that arrives as a deadline passes is not lost, and
   no thread sleeps on a request that another connection already answered. Cost: an idle
   non-blocking listener holds one channel, two streams (128 KiB of rings) and one of the app's 64
   sockets.
5. **Listen grants.** `bind` first asks without a grant. If `netd` answers `ACCESS_DENIED`, `std`
   shows the process's untaken start handles `net_listen`, `net_listen:1`, … in turn, putting each
   back under its name, with one lock held over the whole search, so that a second thread's `bind`
   never misses a grant that is on loan. So an unmodified server works as a service with a
   `net_listen` line. A program that holds a grant itself, as `nc -l` does, uses
   `std::os::sumi::net::{TcpListenerExt, UdpSocketExt}::bind_with_grant`.
6. **`netd` gone.** A connection is `ConnectionReset`. A listener's `accept` and a UDP socket's
   calls are `NetworkDown`, for good: servers retry `ConnectionReset` at once, and would spin. A
   service exits on it and gets fresh grants (R6).
7. **Timeouts and non-blocking.** A read or write timeout is `TimedOut`, a non-blocking call that
   would wait is `WouldBlock`. A zero timeout is `InvalidInput`, as `std` documents. The `std`
   backend waits for `netd`'s answer to a request (options, addresses, `bind`, `send_to`) without a
   deadline, as `std`'s file requests do on Sumi: a datagram that was sent must not be reported as
   failed. `sumi-net`'s calls keep their deadlines, which `dnsd` relies on.
8. **UDP room.** `netd` answers `BUSY` when a socket's send buffer is full, and has no way to say
   when there is room. The `std` backend's blocking `send_to` tries again after 1, 2, 4, 8, then
   every 16 ms until the write timeout; a non-blocking one is `WouldBlock`. The timeout and the
   non-blocking flag govern only this.
9. **IPv4 only.** An IPv6 address is `Unsupported`, so `each_addr` goes on to the next address.
   Multicast, broadcast and `set_linger(Some(_))` are `Unsupported`; `linger()` is `None`;
   `set_broadcast(false)` succeeds.
10. **What stays on `sumi-net`:** `ping` (echo), `net`, `ifconfig` (status and settings), `host`
    (it tells the resolver's errors apart) and `dnsd`.
11. **`shutdown` closes the send end itself**, even under a blocked `write`: `netd` sends the FIN
    only when that end is gone, and a write stuck on a peer that does not read must end. The kernel
    ends a wait on a closed handle with `BadHandle`, and a handle value is never used again for
    another object. A flag set first turns that `BadHandle` into `Closed`. The end is closed before
    `netd` is asked, so a failed request leaves no writer blocked.
12. **Errors.** A TCP connection that was reset says so on every later `read` and `write`, as now;
    `take_error` tells it once. A UDP socket's stored error is told once (it was sticky), and the
    socket goes on. `end_verdict` says `Reset` only for an `Error` event or `netd` gone; another failed read of the control
    channel (`NoMemory`) is returned as itself and not remembered.
13. **Not here:** readiness for async runtimes (`mio`, `tokio`), C sockets (phase 13), TLS (phase
    12).

## Global Constraints

- Work only in `.worktrees/phase11-m5` (branch `claude/phase11-m5`). Subagents never commit and
  never start other agents. The coordinator commits after the tier's reviews (`AGENTS.md`).
- No `cargo xtask` while another session uses it, and no guest run without the owner's go. Host
  tests: `cargo test -p <crate>`; never `--workspace`.
- No uid checks. Nothing outside the machine reaches a listener without a grant (NET4).
- An overlay file never replaces an upstream one; every overlay file and patch hunk is listed in
  `third_party/rust-std-sumi/SUMI.md` (T2).
- Each entry of `docs/invariants.md` stands on its own. No model names in commit messages.
- `cargo fmt` and `cargo clippy` clean for every crate touched.

## Review Focus

1. Two threads on one socket, one blocked in `recv_from` and one in `send_to`: both finish; no
   reply or datagram is lost. (Task 2)
2. `shutdown` or the last drop from one thread while another is blocked in `read` or `write`: the
   blocked call ends, also when the peer never reads. (Task 2)
3. A non-blocking `accept` loop that polls every few milliseconds gets every connection. (Tasks 2, 4)
4. `netd` restarting under a server: `accept` fails with an error the server does not retry in a
   tight loop. (Task 2, host; no guest check restarts `netd`)
5. A program with no `/svc/net` in its view gets an error that says so, never a hang or a panic.
   (Task 4)

## Task 1: `stream_peek`

**Files:** `crates/sumi-abi/src/lib.rs`, `kernel/src/object/stream.rs`,
`kernel/src/user/syscalls/{stream,mod}.rs`, `user/sumi-sys/src/lib.rs`,
`user/testprogs/src/bin/stream_rules.rs`, `docs/invariants.md` (C6), and wherever the repository
lists every call (search for `SYS_HANDLE_INFO` and `stream_info`).

**Interfaces — produces:** `SYS_STREAM_PEEK: u64 = 83`;
`End::peek_with(&self, len: usize, sink: impl FnMut(usize, &[u8]) -> Result<(), Error>) -> Result<usize, Error>`;
`sumi_sys::stream_peek(h: Handle, buf: &mut [u8]) -> Result<usize, Error>` and `stream_peek_raw`.

- [ ] Write the kernel tests beside `read_with`'s: `peek_leaves_the_bytes` (write `abc`, peek 2 is
  `ab`, read 3 is `abc`), `peek_past_a_bounce` (a full ring peeked whole equals what is then read,
  across the ring's wrap), `peek_errors_as_read` (`ShouldWait`, `PeerClosed` once empty,
  `AccessDenied` on a write end, `len` 0 is 0) and `peek_keeps_a_full_ring_full` (no
  `SIG_WRITABLE` for the peer).
- [ ] Add the same cases through the call to `stream_rules`, and a number check to `sumi-abi`'s
  tests. `cargo test -p sumi-abi` fails first.
- [ ] Implement. `peek_with` takes the reader's turn for the whole call, as `read_with`, and copies
  rounds of at most `BOUNCE_BYTES` with no spinning lock held in `sink`. Checks and their order are
  `stream_read`'s.
- [ ] `cargo test -p sumi-abi`, `cargo clippy` for the kernel on both targets. The kernel tests run
  in Task 6.

**Review:** Full (kernel ABI).

## Task 2: shareable sockets in `sumi-net`

**Files:** create `crates/sumi-net/src/{lock,control,error}.rs`; modify
`lib.rs`, `socket.rs`, `tests.rs`; callers only where `&mut` becomes unused.

**Interfaces — consumes:** `sumi_sys::{futex_wait, futex_wake, stream_peek}`. **Produces:**

```rust
// Kernel gains:
fn futex_wait(&self, word: &AtomicU32, expected: u32, deadline_ns: u64) -> Result<(), Error>;
fn futex_wake(&self, word: &AtomicU32, count: u64);
fn stream_peek(&self, h: Handle, buf: &mut [u8]) -> Result<usize, Error>;

impl<K: Kernel> TcpStream<K> {
    pub fn read(&self, buf: &mut [u8], deadline_ns: u64) -> Result<usize, NetError>;
    pub fn peek(&self, buf: &mut [u8], deadline_ns: u64) -> Result<usize, NetError>;
    pub fn write(&self, bytes: &[u8], deadline_ns: u64) -> Result<usize, NetError>;
    pub fn shutdown(&self, how: u8, deadline_ns: u64) -> Result<(), NetError>;
    pub fn take_error(&self) -> Option<NetError>; // drains without waiting; each error once
}
impl<K: Kernel> TcpListener<K> {
    pub fn accept(&self, deadline_ns: u64) -> Result<(TcpStream<K>, (Ipv4, u16)), NetError>;
    pub fn netd_gone(&self) -> bool;
}
impl<K: Kernel> UdpSocket<K> {
    pub fn recv_from(&self, deadline_ns: u64) -> Result<Datagram, NetError>;
    pub fn peek_from(&self, deadline_ns: u64) -> Result<Datagram, NetError>; // stays queued
    pub fn take_error(&self) -> Option<NetError>;
}
```

`connect`, `bind`, `listen`, `send_to`, `local_addr`, `peer_addr` and `set_option` keep their
arguments and take `&self`. The bounds on `K` are those that make the types `Send + Sync`.

- [ ] Give the fake kernel a blocking mode (a `Condvar` notified on every change, real threads) next
  to its present one, where a wait that is not satisfied ends at once.
- [ ] Write the failing tests:
  - `a_blocked_receiver_does_not_hold_up_a_sender`: thread A in `recv_from(FOREVER)`, thread B's
    `send_to` returns `Ok`, then a datagram ends A's call.
  - `each_thread_gets_its_own_reply`: 8 threads, 200 `local_addr` calls each, answered out of order.
  - `the_next_thread_takes_over_the_wait`: the waiter's deadline passes, and a second thread still
    gets the datagram that comes later.
  - `an_error_reaches_reader_and_writer`: both blocked, `netd` queues `Reset` and closes the ends:
    both are `Reset`.
  - `shutdown_from_another_thread`: a blocked `read` ends with `Ok(0)` after `SHUT_READ`; a `write`
    blocked on a full ring that nobody drains ends with `Closed` after `SHUT_WRITE`, the far end
    then sees end of input after the ring's bytes, and later writes are `Closed`.
  - `accept_keeps_its_request`: `accept(0)` twice sends one `Accept`; the answer then goes to the
    third call. `two_threads_accept_two_connections`; `an_accept_left_behind_serves_another_thread`
    (A times out while B waits, one connection comes, B gets it).
  - `more_threads_than_netd_holds_accepts`: 33 threads in `accept` send 32 requests, and 33
    connections reach all of them.
  - `a_late_answer_to_a_send_is_passed_over`: a `send_to` whose deadline ran out is `Deadline`; its
    late answer is not taken for the next one's.
  - `netd_gone_ends_accept_and_recv`: a kept `accept` and a `recv_from` say so, every time.
  - `a_passing_error_is_not_a_reset`: a `NoMemory` read is `NoMemory`, and the next call works.
  - `peek_then_read`, `udp_peek_then_recv`, `take_error_once`.
  - `sockets_are_shareable`: `fn shared<T: Send + Sync>()` for each type.
- [ ] Implement `lock.rs`: a three-state futex mutex, `Mutex<T, K>` with `lock()`; and
  `control.rs` by decision 2. `lock()` has no deadline: whoever holds the lock never waits, and a
  poll must not say `Deadline` while data is queued. `end_verdict` reads the channel itself
  only when there is no waiter; otherwise, while the channel is readable or its peer is gone and
  the state does not say so yet, it waits on the futex for the waiter to sort it.
- [ ] `shutdown` by decision 11. Dropping the last holder closes the stream ends before the control
  channel, as now.
- [ ] `error.rs`: `NetError::kind(self, during: During, netd_gone: bool) -> Kind`, pure, by Task 3's
  table, with a host test of every row but the two the backend decides (marked there). `During` is
  `Connect`, `Bind`, `Accept`, `Stream`, `Datagram`, `Peer` (`peer_addr`, `shutdown`, a TCP stream's
  `local_addr`) or `Request` (any other `local_addr`, options); `Kind` has the names of the `io::ErrorKind`s in the table.
- [ ] Every existing test passes, with only `mut` changed. One exception, by decision 4:
  `accept_timeout_leaves_no_client_handles` now asserts that the ends stay after the timeout and
  close with the listener. The threaded tests pass 50 times in a
  row. Host tests pass for `sumi-net`, and for `dnsd` and `tools` (`--manifest-path
  user-std/Cargo.toml`); `testprogs` builds for both kernel targets.

**Review:** Full (shared interface; concurrency).

## Task 3: the `std` backend

**Files:** create `third_party/rust-std-sumi/files/std/src/sys/pal/sumi/net.rs` and
`files/std/src/os/sumi/net.rs`; modify `files/std/src/os/sumi/mod.rs`, `pal/sumi/startup.rs`,
`patches/0001-sumi-target.patch`, `SUMI.md`, `NIGHTLY`'s neighbours only if needed,
`xtask/src/std_toolchain.rs` (`CRATES`, five), `docs/invariants.md` (T2, NET4).

**Interfaces — produces:**

```rust
// std::os::sumi::net (unstable, sumi_ext)
pub trait TcpListenerExt: Sealed {
    /// `grant` is shown to `netd` and handed back, whatever the answer.
    fn bind_with_grant<A: ToSocketAddrs>(addr: A, grant: &mut Option<OwnedHandle>)
        -> io::Result<TcpListener>;
}
pub trait UdpSocketExt: Sealed { /* the same, for UdpSocket */ }
```

- [ ] Patch: a `sumi` arm in `sys/net/connection/mod.rs` mounting `pal/sumi/net.rs` with `#[path]`;
  `sumi-net` in `std/Cargo.toml` and `Cargo.lock`. `hostname` stays unsupported.
- [ ] Backend: every method of `unsupported.rs`, on `Arc`s, so `duplicate` is a clone. Timeouts,
  the non-blocking flag, `nodelay`, `ttl`, `keepalive` and a UDP socket's connected peer are kept
  beside the socket, shared by its clones. `UdpSocket::send` is `send_to` that peer. Each new
  socket opens `/svc/net` through the kept `ns` connection.
- [ ] Errors: `sumi_net`'s `kind`, turned into `io::ErrorKind` one to one, each with its own words.

  | What `sumi-net` says | `ErrorKind` |
  |---|---|
  | `Reset` / `Refused` / `Closed` | `ConnectionReset` / `ConnectionRefused` / `BrokenPipe` |
  | `TimedOut`; `Deadline` | `TimedOut`; `TimedOut` (the backend: `WouldBlock` when non-blocking) |
  | `Unreachable` / `AccessDenied` / `NoMemory` | `HostUnreachable` / `PermissionDenied` / `OutOfMemory` |
  | `Busy` | `AddrInUse` from `bind`, else `ResourceBusy` (also when `listen` is refused after the port was bound) |
  | `Invalid` | `AddrNotAvailable` from `bind`; `NotConnected` from `peer_addr`, `shutdown` and a TCP stream's `local_addr`; else `InvalidInput` |
  | `NotFound` / `Other(UNSUPPORTED)` / `Declined`, other `Other` | `NotFound` / `Unsupported` / `Other` |
  | `netd` gone, for a listener or a UDP socket | `NetworkDown` |
  | no `/svc/net` in the view; `netd` not up (the backend, from `Net::open`'s status) | `NetworkDown` |

  `UdpSocket::send` and `peer_addr` without a peer are `NotConnected` without asking `netd`. `Busy`
  from `bind` can also mean `netd`'s limits are reached; its words name both.
- [ ] `lookup_host` asks `sumi_net::resolve` with `dnsd`'s default time (12 s). No such name is
  `NotFound`.
- [ ] `startup`: `with_listen_grants(f)` lends the untaken `net_listen*` handles one at a time and
  puts each back; a handle `netd` never returned is gone.
- [ ] `cargo test -p xtask std_toolchain`; build `user-std` for both targets; a scratch program
  (not committed) that names every public `std::net` method compiles.

**Review:** Full (capabilities; shared interface).

## Task 4: the guest check `stdnet`

**Files:** create `user-std/stdnet/{Cargo.toml,src/main.rs}`; modify `user-std/Cargo.toml` and its
lock, `xtask/src/{user,main,net_tools}.rs`, `user/testconf/login-system.conf`.

- [ ] A service of the login boot with `ns = /boot /svc/net /svc/dns` and `net_listen = tcp:7072`,
  using only `std` (and `sumi_ext` for one case). It prints `stdnet: <case> ok` for each case, then
  `stdnet: done`; the first failure is `stdnet: FAIL <case>: <why>` and exit 1. Every wait is
  bounded. Cases:
  `tcp_loopback` (64 KiB each way, server in a thread), `try_clone_both_ways`, `shutdown_ends_a_read`,
  `read_timeout`, `peek`, `nonblocking_accept`, `options`, `refused`, `bind_refused` (0.0.0.0:7073 is
  `PermissionDenied`), `granted_bind` (a plain `TcpListener::bind("0.0.0.0:7072")`, reached through
  10.0.2.15), `udp` (a pair, `peer_addr` and `send` unconnected are `NotConnected`,
  `connect`, `peek_from`, a truncated receive, a non-blocking `send_to` that arrives once),
  `udp_two_threads`,
  `lookup` (`localhost`; `echo.test` is 10.0.2.100; `nx.test` is `NotFound`), `ipv6_unsupported`, and
  `page` (`GET /page` from `httpfake` at 127.0.0.1:80 over `TcpStream`, a 200 whose body is read by
  its `Content-Length`: spec §1's last success line). Not from `web.test`: every guest connection
  there shares QEMU's one `guestfwd` connection, which the login steps' `fetch` uses. `httpfake`
  may still be starting, so a refused connection is tried again for a bounded time. So are
  `granted_bind`'s connection until `net0` has its lease, and `nx.test` until `dnsd` has a server.
- [ ] `no_network`: a second service, `stdnet nonet`, whose view lacks `/svc/net`, gets `NetworkDown`
  from TCP `connect` and `bind` and UDP `bind`, and prints `stdnet: no_network ok`.
- [ ] The login boot waits for the first service's lines in order and for `no_network` on its own (the
  two run side by side), before the steps that type `net down net0` and
  restart the driver, and fails on `stdnet: FAIL` and on `stdnet crashed`.
  A host test holds xtask's list against the program's source, as `netcheck_steps_match_the_program`.
- [ ] `cargo test -p xtask`; `cargo test -p sumi-config` shows no failure beyond the two known ones.

**Review:** Standard. Guest run in Task 6.

## Task 5: `nc` and `fetch` on `std::net`

**Files:** `user-std/tools/src/bin/{nc,fetch}.rs`, `user-std/tools/src/sockets.rs`,
`crates/sumi-net/src/{socket,tests,lib}.rs` (remove `split`).

- [ ] `nc`: `TcpStream::try_clone` and `shutdown(Write)` for the two directions, `UdpSocket` clones
  for UDP, `bind_with_grant` with `privd`'s grant for `-l`. The logic in `tools::nc` stays as it is.
- [ ] `fetch`: `connect_timeout` and both timeouts set to `-T`. `tools::{fetch, http}` stay.
- [ ] `tools::sockets` keeps what the other tools use: the words (`why`, `addresses`), `net` and
  `CALL_NS`. What only `nc` and `fetch` used goes.
- [ ] Remove `split()`, its four types and their tests. Each behaviour those tests held is held by a
  Task 2 test; name the pairs in the report.
- [ ] `cargo test --manifest-path user-std/Cargo.toml -p tools`, `cargo test -p sumi-net`, both Sumi
  targets build. What `nc` and `fetch` print is unchanged.

**Review:** Full (`nc` handles a listen grant).

## Task 6: guest runs (owner's go)

- [ ] Take the QEMU lock. Both architectures: `test --boots`, and `ktest all` (on x86 through the
  full `test` with the two known `sumi-config` tests left out). Expected failures are only those of
  milestone 4's final runs.
- [ ] Record commands, times, counts and failures in the follow-ups.

## Task 7: docs, fix wave, close

- [ ] Docs under `docs/AGENTS.md`: a new developers page `std-net` (what works, what does not, the
  errors, grants, an example), declared in `docs/subsystems/networking/subsystem.toml`;
  `sockets`, `resolving-names`, `listen-grants`, `netd`, `networking-changes`,
  `guest-network-checks` and `network-tools` where they change. `cargo xtask docs check` is green.
- [ ] Spec §5.7 and §8 as built; the milestone plan's status; the backend's place (`pal/sumi/net.rs`,
  as the overlay's other files, not `sys/net/`); the follow-ups' "For milestone 5"
  items closed; invariants C6, T2, NET4 to NET7 checked against the code.
- [ ] One fix wave for collected minors, then the final whole-branch reviews (Full). Ask the owner
  before merging or pushing.
