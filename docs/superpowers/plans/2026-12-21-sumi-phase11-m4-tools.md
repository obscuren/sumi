# Phase 11 milestone 4: the network tools — implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Status (22 December 2026):** closed and merged into main. All tasks are done, with the
fix wave of Task 14 (`96396f59`, `545ac06c`, `c15db9bd`, `a5a6cea4`) and Tasks 15 to 17, which
the plan `2026-12-22-sumi-phase11-m4-additions.md` added. The guest checks passed on x86 and
aarch64 before the fix wave, and again on both with the final code (`9c132226`). Still open: the
owner's own check against the internet with `cargo xtask run`. Task 12's two aarch64 steps
without a card were dropped, because that machine has a card since the additions' Task 16. The checkboxes below were not ticked; the commits and the
follow-ups file are the record.

**Goal:** People can see and change the network and use it: `net`, `ifconfig`, `ping`, `nc`,
`host` and `fetch`. The milestone also builds five of the owner's rulings of 21 December 2026:
changes last until reboot with `net save` (R2), answered pings (R3), `net renew` (R5), the
machine's own addresses through `lo` (R7) and the desktop terminal's network (R8).

**Architecture:** The tools are `std` binaries in `user-std/tools`, built on the internal
client crate `sumi-net` (milestone 5 moves the fitting parts to `std::net`). Their parsing,
output and protocol logic live in host-tested modules of the tools library: a
`net` module (status display, address parsing, settings), a `ping` summary, an `nc` relay and
an HTTP/1.1 client for `fetch`. The binaries only connect those modules to `sumi-net` and
`privd`. Changes go through a configure grant the tool asks `privd` for, as `devctl restart`
does. `netd` gains `Save` and `Renew`, stops writing `/etc/net.conf` on `Configure`, answers
pings unless told not to, and delivers traffic to its own addresses through `lo`.

**Tech Stack:** Rust: `std` (pinned nightly plus the overlay) for the tools, `netd` and
`privd`; `no_std` for `sumi-net`, `sumi-proto` and `sumi-abi`. smoltcp 0.14 (vendored, one
more feature enabled). QEMU slirp. No new dependency.

**Spec:** `docs/superpowers/specs/2026-12-19-sumi-phase11-networking-design.md` §1 (the success
list), §3 (rulings R2, R3, R5, R7, R8), §5.2, §5.4, §5.6, §5.7, §6, §7. Milestone 3's plan:
`2026-12-21-sumi-phase11-m3-dnsd.md`. Open items: `2026-12-19-sumi-phase11-followups.md`.

**Owner answers for this plan (21 December 2026):**
- **Unsaved settings are lost when `netd` restarts.** `netd` starts from `/etc/net.conf`, as a
  BSD system rereads `rc.conf` when its network restarts. Nothing holds the running settings
  outside `netd`.
- **`net sockets -a` goes through `privd`, like `ps -a`.** A new action, `net.sockets`, with
  the box line "list every program's network connections", returns a snapshot of every
  app's sockets after policy and the box. Without it, `net sockets` shows the person's own app.
- **`net save` and `net renew` need the configure grant**, as the other changes do: one
  `net.configure net0` approval covers a change and its save. `Save` writes every
  interface's running settings.
- **`net save` refuses while the file read at boot was refused** (second round, after the plan
  review): it fails with `/etc/net.conf was refused at boot (line N); fix the file first`,
  so a hand-written file and its comments are never overwritten by defaults. Changes still
  work until reboot.
- **Leading zeros are refused everywhere**: `/etc/net.conf`, `/etc/hosts` and the tools all
  refuse `010.0.2.15` (some C libraries read it as octal). A `net.conf` with one is refused at
  boot with its line number.
- **The read-only save is covered by a host test** (`save_failure_leaves_running_settings`); no
  extra guest boot.
- **`fetch` follows FreeBSD**: a URL with no file name saves to `fetch.out`. The success list's
  "`fetch http://example.com/` prints the page" becomes `fetch -o - http://example.com/`
  (spec §1 reworded in Task 13).

**Decisions this plan makes** (the spec leaves these to the builder, or the code showed what
the spec's wording needs; each is marked *[plan]* where used):
1. **Ordinals.** `SAVE` = `0x1783`, `RENEW` = `0x1784`, both on a configure grant and on
   `/admin/net`. A plain connection is `ACCESS_DENIED`, as for `CONFIGURE`.
2. **What `Status` says about the file.** `StatusReply` gains `file: FileState`, one of
   `Same`, `Differs`, `Missing` (no `/etc/net.conf`; the defaults run), `Refused { line: u16 }`
   (`netd` refused the file at start and runs the defaults; `line` 0 when unreadable), and
   `answer_ping: bool`. `netd` keeps the setting it read and compares the running setting
   with it. With R2 only `Save` writes, and `Save` on a refused file is refused (owner's
   answer), so the follow-ups item that a refused file is overwritten by the next change is
   settled. A `Save` that fails says why: a non-`OK` status followed by `Failed { reason }`
   (`read-only`, `refused at boot (line N)`, or the write's error). Every such status is `UNAVAILABLE`.
   A fixed file is read only at `netd`'s next start, so after fixing a refused file by hand,
   `net save` stays refused until a reboot or a `netd` restart (Task 13 says so).
3. **Answering pings (R3).** smoltcp answers echo requests only when built with
   `auto-icmp-echo-reply`, a compile-time feature with no runtime switch. `netd` enables the
   feature in its own `Cargo.toml` (the vendored crate is unchanged, T10) and, when
   `answer_ping = no`, drops an IPv4 ICMP echo request addressed to the machine before smoltcp
   sees it, on `net0` and on `lo`. **An echo request to a broadcast address (255.255.255.255
   or `net0`'s subnet broadcast) is always dropped**, as Linux does by default
   (`icmp_echo_ignore_broadcasts`), since smoltcp would otherwise answer it.
   `answer_ping = yes|no` is one key of `/etc/net.conf`, lowercase exactly, default yes; any
   other value refuses the file like any other bad line.
4. **Own addresses through `lo` (R7).** `Stack::route` sends a packet whose destination is one
   of `net0`'s addresses to `lo`. `lo` carries `net0`'s applied addresses as `/32` entries
   beside 127.0.0.1/8 while they apply, and drops them when they go. A socket bound to
   `net0`'s address is also placed in `lo`'s socket set, as a 0.0.0.0 listener already is.
   Who may bind (NET4) is unchanged: it is still decided over the frame devices' addresses.
   `lo`'s `/32` entries are synchronised from one place (`Stack::sync_lo_addrs`), called
   whenever `net0`'s applied addresses change. A socket placed in both sets is charged for
   each set, as a 0.0.0.0 socket already is (NET6, `UDP_CHARGE * serves().len()`). smoltcp's default of two addresses per interface fits 127/8 plus one `net0` address.
5. **`privd`'s `net.sockets`** works like `processes.list`: after policy and the box, `privd`
   asks `/admin/net` for `Sockets` and answers the request with a fresh channel on which it has
   written one `SocketList` message, with nothing after it. `privd` keeps its own end until
   the reader closes its end, which frees the app's place; the tool reads the one message and
   must not wait for a close. The
   same per-app snapshot limit (`snapshots.full(app)`) applies. It has no target, so it is
   remembered by action alone.
6. **System images.** `net`, `ifconfig` and `nc` ask `privd`, so the box should name them.
   They are appended to `sumi_abi::SYSTEM_IMAGES`, in that order, after `ps` (append only).
   `kurafsd` tags images by name from that list, so appending is enough.
7. **How `ifconfig net0 inet ADDR` keeps the rest.** It sends `Static` with the new address and
   the interface's current gateway and DNS servers (from `Status`), so changing the address
   alone does not drop the route. On a down interface `Status` shows no gateway, so the tool
   says `ifconfig: net0 is down; bring it up first or use net static` and changes nothing.
   `ifconfig net0 dhcp` sends `Dhcp`.
8. **`fetch` without a file name** saves to `fetch.out`, as FreeBSD's does (owner's answer).
9. **Defaults.** `ping` follows FreeBSD: 56 data bytes, 1 s interval (`-i` at least 1 s, the
   unprivileged minimum), `-W` the wait for each reply in milliseconds (default 10 000), runs
   until stopped without `-c`. `nc`: no timeout without `-w`. `fetch`: `-T`
   60 s, at most 5 redirects, bodies by `Content-Length`, chunked, or until close.
   `host`: 12 s.
10. **Exit codes** follow the originals: `ping` 0 if any reply came, 2 if none, 64 for a usage
    error. `host` 1 when not found. `nc` 1 on a refused or failed connection. `fetch` 1 on any
    failure. `net` and `ifconfig` 1 on a refused change, 2 for a usage error.
11. **The guest checks run the tools from the logged-in `test` session**, as milestone 3's
    restart step does: the steps type the command, `sessiontest` runs it with stdin closed
    and logs each output line as `checker  <program>  <line>`, then
    `checker  <program> ended (…)`. On x86, `fetch` reaches a **host HTTP server through a
    `guestfwd`** at 10.0.2.101:80 (spec §6 and §8: the check profile against forwards; HTTP
    is TCP, which `guestfwd` carries, unlike milestone 3's DNS). `xtask/src/net.rs` serves it
    as it serves the echo. A test service `httpfake` serves the same pages on 127.0.0.1:80 (it
    runs on both architectures, since `login-system.conf` is shared; only aarch64, which has
    no card, fetches from it), and the login disk's `/etc/hosts` maps `web.test` to
    127.0.0.1 there (x86's maps it to 10.0.2.101). A second test service, `ncpeer`, connects
    to 127.0.0.1:7000 every 500 ms, sends `hello from ncpeer\n` once connected and closes; it
    keeps trying for 600 s. `nc -l 127.0.0.1 7000` prints the line and exits when the peer
    closes, its stdin having ended. Both services also run in the Doom boot, which shares the
    configuration; their cost is a few hundred frames. The §1 item "two `nc` talk" is checked
    with `ncpeer` as the other side, not a second `nc`.
12. **`net up` on a `netd` that started without a device** still restarts `netd` (exit 7), since
    only `init` can rebuild its view with `/dev/net0` (`ns_optional`, `services-system.conf`),
    but it no longer writes the file. `netd` clears the running `down` mark. If the file does
    not mark `net0` down, it answers `OK` and exits 7; the restarted `netd` comes up with the
    card. If the file marks `net0` down, a restart would start it down again (unsaved settings
    are lost on a restart, owner's answer), so it answers `UNAVAILABLE` with `Failed { reason:
    "net0 is down in /etc/net.conf; net save, then net up again" }` and does not exit; the
    cleared running mark means that `net save` writes `net0` up, and the next `net up`
    restarts.
13. **Listing one's grants** (`net grants`): a new plain-connection request `Grants`
    (`GRANTS` = `0x1702`) answers the asking app's live listen grants (protocol and port) from
    `netd`'s per-app table. No authority is needed beyond `/svc/net`: an app sees only its own.
14. **`Renew` on a configure grant** checks the grant's interface: a grant for `net1` renewing
    `net0` is `ACCESS_DENIED`. `Save` writes every interface and is allowed on any configure
    grant (owner's answer).

## Global Constraints

- Work only in `.worktrees/phase11-m4` on `claude/phase11-m4`, branched from main at 111fa1f1.
  Never touch other sessions' branches. Merge and push only on the owner's word.
- **No `cargo xtask` while another session might use it; no guest run before the owner's
  go.** Host checks are `cargo test -p <crate>` or
  `cargo test --manifest-path user-std/Cargo.toml -p <crate> --lib`; never `--workspace`.
- Subagents use opus or sonnet, never fable. Commit messages carry no model identifiers.
- Only Critical or Important review findings block a task. Minors go to Task 14's fix wave.
- Every commit passes the AGENTS.md tier its diff calls for. Tasks 1–6 and 12 are **Full**
  (`sumi-proto`, `netd`, `privd`, kernel and user ABI, views and permissions, boot config).
  Tasks 7–11 are **Standard** unless they touch those areas. Doc-only fixes are **Light**.
- A tool with a Unix name implements a documented subset of the real tool's flags with the
  same meaning, refuses unknown flags, and its help lists exactly what it supports (D7). The
  name `curl` stays free for the real curl.
- No uid-0 checks. Authority is a grant or the admin node (N10).
- `docs/invariants.md` is updated in the task that builds each rule. Each entry stands on its
  own. Every edit there makes the pages that list it as a source stale; Task 13 re-verifies.
- Never run `cargo fmt` on existing crates. Format new files only.

## Review Focus

1. **A change refused halfway.** The box is declined, the grant cannot be had, or `netd` says
   `INVALID`. Expected: the tool says why, exits 1, and nothing changed. Tests:
   `refused_grant_changes_nothing` (Task 7), `save_and_renew_need_a_grant` (Task 2).
   (One deliberate exception: decision 12's down-marked `net up` without a device answers
   `UNAVAILABLE` but leaves the running `down` mark cleared, so that `net save` writes `net0` up.)
2. **`net save` on a read-only `/etc`.** Expected: `UNAVAILABLE`, the running settings unchanged
   and still `Differs`, no `net.conf.new` left; every other change still works. Test:
   `save_failure_leaves_running_settings` (Task 2).
3. **A hostile or broken HTTP server.** No status line, a header over 8 KiB, a negative or huge
   `Content-Length`, a bad chunk size, a redirect loop, a redirect to `https://`. Expected: a
   clear error, never a panic or an unbounded read. Tests: `fetch_refuses_bad_responses`,
   `redirects_stop_at_five`, `https_redirect_is_refused` (Task 11).
4. **Address input that looks right and is not.** `10.0.2.300`, `10.0.2.15/33`, a netmask with
   holes (`255.0.255.0`), a leading zero, `0.0.0.0` as an address. Expected: refused before any
   request, with the reason. Test: `addresses_are_checked_before_sending` (Task 7).
5. **A ping to a host that never answers, or to nowhere.** Expected: each request waits `-W`,
   the summary still prints, exit 2; "no route" when `net0` has no address. Tests:
   `summary_with_no_replies`, `no_route_is_said` (Task 9).

---

### Task 1: The protocol and the client

**Files:**
- Modify: `crates/sumi-proto/src/net.rs` (ordinals, `Save`, `Renew`, `Grants`,
  `GrantList`, `FileState`, `Failed`, `StatusReply` fields), `crates/sumi-proto/src/tests.rs`
- Modify: `crates/sumi-net/src/lib.rs` (a `Grant` client, `Net::sockets`),
  `crates/sumi-net/src/tests.rs`

**Interfaces:**
- Produces: `sumi_proto::net::{SAVE, RENEW, GRANTS, Save, Renew { iface: String }, Grants,
  GrantList { grants: Vec<(Proto, u16)> }, FileState, Failed { reason: String }}` (`Failed`,
  at most 96 bytes of reason, follows a non-`OK` header for `Save`);
  `StatusReply { interfaces, file: FileState, answer_ping: bool }`;
  `sumi_net::ConfigureGrant<K>` with `from_handle(k: K, grant: Handle) -> ConfigureGrant<K>`,
  `configure(&self, iface: &str, setting: Setting, deadline_ns: u64) -> Result<(), NetError>`,
  `save(&self, deadline_ns: u64) -> Result<(), NetError>`,
  `renew(&self, iface: &str, deadline_ns: u64) -> Result<(), NetError>`,
  `status(&self, deadline_ns: u64) -> Result<StatusReply, NetError>`;
  `Net::sockets(&self, deadline_ns: u64) -> Result<SocketList, NetError>` (own app's);
  `Net::grants(&self, deadline_ns: u64) -> Result<GrantList, NetError>` (own app's);
  `NetError::Refused(String)` for a `Save` or `Configure` answered with a reason
  (`sumi_net::call` drops a non-`OK` reply's body, so these use `await_reply` and decode the
  `Failed` that follows).

- [ ] **Step 1: Write the failing tests** in `crates/sumi-proto/src/tests.rs`:
  `save_and_renew_round_trip` (both encode and decode; `Renew` with an empty name or one over
  `IFACE_NAME_MAX` is `BAD_MESSAGE`), `status_carries_file_state` (each `FileState`, including
  `Refused { line: 0 }` and `Refused { line: 65535 }`, round-trips with `answer_ping` both
  ways), `grants_round_trip`, `failed_reason_bounded` (97 bytes is `BAD_MESSAGE`), and extend
  `net_ordinals_are_unique` with `SAVE`, `RENEW` and `GRANTS`. In
  `crates/sumi-net/src/tests.rs`: `configure_grant_sends_on_its_handle` (the fake kernel sees
  `Configure`, `Save` and `Renew` written to the grant handle, never to the `/svc/net`
  connection, and maps `ACCESS_DENIED` to `NetError::AccessDenied`) and
  `sockets_lists_own_app`, `grants_lists_own_app` and `refused_carries_the_reason` (an
  `UNAVAILABLE` with `Failed { reason }` becomes `NetError::Refused(reason)`).
- [ ] **Step 2:** `cargo test -p sumi-proto` and `cargo test -p sumi-net`: the new tests fail to
  compile.
- [ ] **Step 3: Implement** the messages and the client. `FileState` encodes as one byte
  (0 `Same`, 1 `Differs`, 2 `Missing`, 3 `Refused`) followed by `line` as `u16` only for
  `Refused`; `answer_ping` follows as one byte. *[plan]* decisions 1 and 2.
- [ ] **Step 4:** both crates' tests pass.
- [ ] **Step 5:** Full review, then commit: `net: add Save, Renew and the settings file state
  to the network protocol`.

### Task 2: `netd`: changes last until reboot, `Save` and `Renew` (R2, R5)

**Files:**
- Modify: `user-std/netd/src/configure.rs`, `conns.rs`, `conf.rs`, `iface.rs`, `program.rs`,
  `main.rs` (module docs), `access.rs` (the grant list), `sockets.rs` (the milestone-2 tests
  that pin save-first, from about line 4349), `tests.rs`

**Interfaces:**
- Consumes: Task 1's messages.
- Produces: `netd` answers `Configure` without writing the file; `Save` writes
  `NetConf::text` of the running settings through the existing `.new`, sync, rename path;
  `Renew { iface }` restarts DHCP on a DHCP interface; `Status` reports `file` and
  `answer_ping`.

- [ ] **Step 1: Write the failing tests:** `configure_does_not_write_the_file` (after a
  changing `Configure` the fake file is unchanged and `Status.file` is `Differs`; the same
  `Configure` back gives `Same`), `save_writes_the_running_settings` (then `Same`),
  `save_refused_after_a_refused_file` (`Failed { reason }` names the line; the file is
  untouched), `up_without_device_under_r2` (the file is never written; with the file not
  marking `net0` down, `OK` and the exit-7 outcome; with it marking `net0` down, `UNAVAILABLE`
  with the reason, no exit, and a following `Save` writes `net0` up),
  `grants_lists_own_app_only`, `renew_on_another_interfaces_grant_is_denied`,
  `leading_zero_refuses_the_file` (`010.0.2.15` on line 2 refuses the file, line 2),
  `save_failure_leaves_running_settings` (a read-only fake answers `UNAVAILABLE` with
  `Failed { reason: "read-only" }`, leaves no
  `net.conf.new`, keeps `Differs` and the running setting), `refused_file_is_reported`
  (`Refused { line: 3 }` for a bad third line),
  `missing_file_is_missing`, `renew_restarts_dhcp` (the DHCP client is reset; a lease is asked
  for again), `renew_on_static_is_invalid`, `save_and_renew_need_a_grant` (`ACCESS_DENIED` on
  a plain connection, accepted on a configure grant and on `/admin/net`).
- [ ] **Step 2:** `cargo test --manifest-path user-std/Cargo.toml -p netd --lib`: they fail.
- [ ] **Step 3: Implement.** `netd` keeps the `NetConf` it read (or `Missing`/`Refused`) beside
  the running one and compares the two for `Status`. A comment-only difference is not a
  difference (compare the parsed settings, not the text). `netd` never writes the file at start.
  The heading comment `NetConf::text` writes names `net save`, not `net, ifconfig`.
  *[plan]* decisions 12, 13 and 14; `conf::parse_ipv4` refuses a leading zero (owner's answer;
  `dnsd`'s `dotted_quad` already does).
- [ ] **Step 4:** `netd`'s tests pass; the milestone-2 tests that pinned "every `Configure`
  saves first" are rewritten to the new rule, not deleted.
- [ ] **Step 5:** Update NET5 in `docs/invariants.md` (changes running only; `Save` and `Renew`
  on a configure grant or `/admin/net`; unsaved changes lost on a `netd` restart, by the
  owner's answer). Full review, commit: `netd: keep changes until reboot, add Save and Renew`.

### Task 3: `netd` answers pings (R3)

**Files:**
- Modify: `user-std/netd/Cargo.toml` (add `auto-icmp-echo-reply`), `conf.rs` (the
  `answer_ping` key), `device.rs` and `iface.rs` (the drop filter), `echo.rs` (module docs),
  `tests.rs`; `third_party/smoltcp/SUMI.md` (the features list) and spec §5.2's features

**Interfaces:**
- Produces: `conf::NetConf.answer_ping: bool`; `iface::drops_echo_request(frame: &[u8],
  answer: bool, broadcasts: &[Ipv4]) -> bool`: true for an IPv4 ICMP type 8 when `answer` is
  false, or when its destination is in `broadcasts` (255.255.255.255 and `net0`'s subnet
  broadcast); used on `net0`'s receive path and `lo`'s queue.

- [ ] **Step 1: Write the failing tests:** `answer_ping_parses` (`yes`, `no`; `maybe` refuses
  the file with `answer_ping: expected yes or no`; the key may appear once), `text_keeps_answer_ping`
  (only written when `no`), `echo_request_answered_by_default` (a request to `lo`'s
  127.0.0.1 through the stack gets a reply), `echo_request_dropped_when_off`, and
  `drops_echo_request_matches_only_requests_to_us` (a reply, another type, another address,
  a short frame: not dropped), `broadcast_echo_always_dropped` (255.255.255.255 and
  10.0.2.255 dropped with `answer` true and false).
- [ ] **Step 2:** they fail.
- [ ] **Step 3: Implement** *[plan]* decision 3.
- [ ] **Step 4:** `netd`'s tests pass.
- [ ] **Step 5:** NET8 in `docs/invariants.md` says pings are answered unless
  `answer_ping = no`. Full review, commit: `netd: answer pings unless net.conf says not to`.

### Task 4: `netd` delivers to its own addresses through `lo` (R7)

**Files:**
- Modify: `user-std/netd/src/iface.rs` (`route`, `sync_lo_addrs`), `sockets.rs` and
  `tcp.rs` (`Listener::serves`; placing a socket bound to `net0`'s address in `lo`'s set),
  `limits.rs` (charged per set), `tests.rs`

**Interfaces:**
- Produces: `Stack::route(dst)` returns `Which::Lo` for 127/8 and for any of
  `frame_addrs()`; `lo`'s interface holds `net0`'s applied addresses as `/32`.

- [ ] **Step 1: Write the failing tests:** `own_address_routes_through_lo`,
  `tcp_to_own_address_stays_local` (a listener on 0.0.0.0 with a grant and one bound to
  `net0`'s address each accept a connection to `net0`'s address; the fake device transmits no
  frame), `udp_to_own_address_stays_local`, `ping_own_address_answered` (with R3 on),
  `lo_drops_addresses_when_net0_loses_them` (after `Down` or a lost lease, a connect to the old
  address finds no route), and `own_address_bind_rule_unchanged` (binding `net0`'s address still
  needs a grant), `socket_in_both_sets_charged_per_set`.
- [ ] **Step 2:** they fail.
- [ ] **Step 3: Implement** *[plan]* decision 4.
- [ ] **Step 4:** `netd`'s tests pass.
- [ ] **Step 5:** a new invariant entry in §18 states R7 with its symbols and tests. Full
  review, commit: `netd: deliver traffic to the machine's own addresses through lo`.

### Task 5: `privd`'s `net.sockets` and the system images

**Files:**
- Modify: `crates/sumi-proto/src/privilege.rs` (`NET_SOCKETS`; the `NET_LISTEN` doc comment,
  the follow-ups item: a listen grant is shown in `Bind`), `user-std/privd/src/lib.rs`,
  `user-std/privd/src/program.rs` (the snapshot channel, beside `processes.list`'s),
  `user-std/privd/src/tests.rs`, `user/conf/policy.conf`, `user/testconf/policy.conf` (the
  test line, `remember=0`)
- Modify: `crates/sumi-abi/src/lib.rs` (`SYSTEM_IMAGES` += `net`, `ifconfig`, `nc`)

**Interfaces:**
- Produces: `sumi_proto::privilege::NET_SOCKETS = "net.sockets"`; `privilege::request(view,
  NET_SOCKETS, "", deadline)` returns the snapshot channel holding one `SocketList`
  (*[plan]* decision 5); the tool decodes it.

- [ ] **Step 1: Write the failing tests:** `net_sockets_box_line` (the line reads "list every
  program's network connections" and fits the box with the longest program name),
  `net_sockets_writes_one_snapshot_and_nothing_after` (the channel holds one `SocketList`),
  `net_sockets_counts_against_the_snapshot_limit`, `net_sockets_refused_without_policy`,
  `net_sockets_remembered_by_action`, and in `sumi-abi` a test that `SYSTEM_IMAGES` ends
  `["ps", "net", "ifconfig", "nc"]` (append only: the earlier tags keep their numbers).
- [ ] **Step 2:** they fail.
- [ ] **Step 3: Implement** *[plan]* decisions 5 and 6. `privd` asks `/admin/net` for `Sockets`
  and passes the rows on; it holds no grant.
- [ ] **Step 4:** `privd`, `sumi-proto` and `sumi-abi` tests pass.
- [ ] **Step 5:** the `privd` entry and A6 in `docs/invariants.md` name `net.sockets`. Full
  review, commit: `privd: list every app's sockets after the box; name the network tools`.

### Task 6: The desktop terminal's network (R8)

**Files:**
- Create or modify: a library constant `appd::terminal::VIEW` (the terminal's path list,
  host-testable; `driver` compiles only for Sumi), used by `user-std/appd/src/driver/desktop.rs`
  in place of its inline `ns::derive` list; `docs/hierarchy.md`

**Interfaces:**
- Produces: a terminal started by `appd` on the desktop can open both services.

- [ ] **Step 1:** before editing, check `git log main -- user-std/appd` and the desktop
  worktrees' branches for open work on this file; if another session is changing it, stop and
  report (the coordinator agrees the change with that session).
- [ ] **Step 2: Write the failing test** `desktop_terminal_view_keeps_the_network` on
  `appd::terminal::VIEW` (it holds `/svc/net` and `/svc/dns`, and otherwise exactly today's
  paths). A derived view keeps only what `appd`'s own view holds: check `appd`'s view in
  `user/conf` keeps both, and add them there if not (`sumi-config` test).
- [ ] **Step 3:** implement; `cargo test --manifest-path user-std/Cargo.toml -p appd --lib`
  passes.
- [ ] **Step 4:** Full review (views and permissions), commit: `appd: give the desktop terminal
  the network services`.

### Task 7: The `net` tool

**Files:**
- Create: `user-std/tools/src/net.rs` (shared by `net` and `ifconfig`),
  `user-std/tools/src/bin/net.rs`
- Modify: `user-std/tools/src/lib.rs`, `user-std/tools/src/specs.rs` (`NET`),
  `user-std/tools/Cargo.toml`, `xtask/src/user.rs` (the program list), host tests beside the
  module

**Interfaces:**
- Consumes: Task 1's client; `sumi_rt::privilege::request(view, NET_CONFIGURE, "net0",
  deadline)`; for `-a`, `privilege::request(view, NET_SOCKETS, "", deadline)` and reading the
  snapshot channel as `platform.rs`'s `read_parts` does.
- Produces in `tools::net`: `parse_cidr(&str) -> Result<([u8; 4], u8), String>`,
  `parse_netmask(&str) -> Result<u8, String>`, `parse_addr(&str) -> Result<[u8; 4], String>`,
  `show_summary(&StatusReply) -> String`, `show_sockets(&SocketList) -> String`,
  `Change` (the parsed change commands) and `parse_change(&[&str]) -> Result<Change, String>`;
  the seam `trait NetOps { fn status(&mut self) -> Result<StatusReply, String>; fn grant(&mut
  self, iface: &str) -> Result<(), String>; fn send(&mut self, change: &Change) -> Result<(),
  String>; }` and `run_change(change: &Change, ops: &mut impl NetOps, out: &mut impl Write)
  -> i32`, which the binary drives with the real client and `privd`.

- [ ] **Step 1: Write the failing tests:** `addresses_are_checked_before_sending` (Review
  Focus 4: `10.0.2.300`, `/33`, `255.0.255.0`, `010.0.2.15`, `0.0.0.0` refused with the
  reason; `10.0.2.15/24` and `255.255.255.0` → 24 accepted), `summary_shows_each_interface`
  (pinned, for a DHCP `net0` and `lo`:
  ```text
  net0  up  52:54:00:12:34:56  10.0.2.15/24  dhcp, lease 86400 s
        gateway 10.0.2.2  dns 10.0.2.3
        rx 120  tx 98  dropped 0  driver restarts 0
  lo    up  127.0.0.1/8
  pings: answered
  settings: same as /etc/net.conf
  ```
  A down interface shows `down` and no address; a static one `static` in place of the lease;
  `net if` prints the interface lines, `net route` `default via 10.0.2.2 dev net0` (or
  `no default route`), `net dns` one server a line, `net sockets` the `SocketList` rows as
  `tcp  127.0.0.1:7000  listen` / `udp  0.0.0.0:53000  10.0.2.3:53`, with the app number first
  under `-a`, and `net grants` `tcp 8080` a line or `no listen grants`),
  `summary_says_how_the_file_stands` (one line each: `settings: same as /etc/net.conf`,
  `settings: changed since boot; net save keeps them`, `settings: no /etc/net.conf; defaults`,
  `settings: /etc/net.conf was refused (line 3); defaults`), `summary_shows_pings_off`,
  `parse_change_matches_the_spec` (`dhcp net0`, `static net0 10.0.2.15/24 gateway 10.0.2.2 dns
  10.0.2.3`, `dns` with two and three servers, four refused, `up net0`, `down net0`,
  `renew net0`, `save`; anything else is a usage error),
  `refused_grant_changes_nothing` (Review Focus 1: the binary's change path, with a fake that
  refuses the grant, sends no request and exits 1 with `net: not allowed: …`, through
  `run_change` and a fake `NetOps`), `change_prints_the_settings_line` (after a change the
  tool prints the interface line and the `settings:` line).
- [ ] **Step 2:** `cargo test --manifest-path user-std/Cargo.toml -p tools --lib net`: fail.
- [ ] **Step 3: Implement.** `net` with no arguments prints the summary; `net if`, `net route`,
  `net dns`, `net sockets [-a]`, `net grants` (the listen grants the person's app holds: none
  are listed by `Grants`, *[plan]* decision 13) print their part. A change asks `privd` for
  `net.configure net0` (`save` too, by the owner's answer), sends the request on the grant and
  prints the interface line and the `settings:` line. Help lists exactly these commands.
- [ ] **Step 4:** the tools tests pass; `net` builds for the Sumi target (`cargo check` as the
  milestone-2 tasks did).
- [ ] **Step 5:** Standard review (Full if the reviewer finds it touches permissions beyond
  calling `privd`), commit: `tools: add net`.

### Task 8: `ifconfig`

**Files:**
- Create: `user-std/tools/src/bin/ifconfig.rs`; modify `specs.rs` (`IFCONFIG`), `Cargo.toml`,
  `xtask/src/user.rs`; tests in `tools::net`

**Interfaces:**
- Consumes: Task 7's `tools::net` parsers and the grant path.
- Produces: `tools::net::show_ifconfig(&Iface) -> String`.

- [ ] **Step 1: Write the failing tests:** `ifconfig_output_is_bsd_shaped` (pinned: `net0:
  flags=<UP> mtu 1500`, `ether 52:54:00:12:34:56`, `inet 10.0.2.15 netmask 0xffffff00
  broadcast 10.0.2.255`; `lo0`-style naming is not used, the name stays `lo`),
  `ifconfig_parses_its_subset` (`ifconfig`, `-a`, `net0`, `net0 inet 10.0.0.5/24`,
  `net0 inet 10.0.0.5 netmask 255.255.255.0`, `net0 up`, `net0 down`, `net0 dhcp`; `-l`, `alias`,
  `mtu` and any other word refused), `inet_keeps_gateway_and_dns` and
  `inet_on_a_down_interface_is_refused` (*[plan]* decision 7).
- [ ] **Step 2–4:** fail, implement, pass, Sumi `cargo check`.
- [ ] **Step 5:** Standard review, commit: `tools: add ifconfig`.

### Task 9: `ping` and `host`

**Files:**
- Create: `user-std/tools/src/ping.rs`, `user-std/tools/src/bin/ping.rs`,
  `user-std/tools/src/bin/host.rs`; modify `specs.rs` (`PING`, `HOST`), `Cargo.toml`,
  `xtask/src/user.rs`

**Interfaces:**
- Consumes: `sumi_net::{Echo, resolve}`.
- Produces: `tools::ping::Stats` with `record(rtt_us: Option<u32>)`, `summary(target: &str)
  -> String` and `exit_code(&self) -> i32` (0 with any reply, 2 with none);
  `tools::ping::reply_line(bytes: usize, from: [u8; 4], seq: u16, rtt_us: u32) -> String`;
  `tools::ping::no_route() -> &'static str`.

- [ ] **Step 1: Write the failing tests:** `reply_line_is_bsd_shaped` (`64 bytes from 10.0.2.2:
  icmp_seq=0 time=0.512 ms`), `summary_counts_and_times` (`--- 10.0.2.2 ping statistics ---`,
  `3 packets transmitted, 2 packets received, 33.3% packet loss`,
  `round-trip min/avg/max/stddev = 0.400/0.500/0.600/0.100 ms`), `summary_with_no_replies`
  (Review Focus 5: no round-trip line; `exit_code` is 2), `no_route_is_said`
  (`ping: sendto: No route to host`), `ping_flags` (`-c`, `-i` (at least 1 s), `-W`
  (milliseconds), `-s` (0–1472); others refused), `host_prints_addresses` (`example.com has address
  93.184.216.34`, one line an address) and `host_not_found` (`Host nope.test not found:
  3(NXDOMAIN)`, exit 1; `TIMED_OUT` prints `;; connection timed out; no servers could be
  reached`).
- [ ] **Step 2–4:** fail, implement (*[plan]* decisions 9 and 10), pass, Sumi `cargo check`.
- [ ] **Step 5:** Standard review, commit: `tools: add ping and host`.

### Task 10: `nc`

**Files:**
- Create: `user-std/tools/src/nc.rs`, `user-std/tools/src/bin/nc.rs`; modify `specs.rs`
  (`NC`), `Cargo.toml`, `xtask/src/user.rs`

**Interfaces:**
- Consumes: `sumi_net::{TcpStream, TcpListener, UdpSocket}`; for `-l` on an address other
  than 127/8, `privilege::request(view, NET_LISTEN, "tcp:<port>" or "udp:<port>", …)`.
- Produces: `tools::nc::Options` and `parse(&[&str]) -> Result<Options, String>`;
  `tools::nc::relay<S: Read + Write>(sock: &mut S, input: impl Read, out: impl Write,
  shutdown_at_eof: bool) -> Result<(), String>` copying stdin to the socket and the socket to
  stdout, ending when the socket's input ends (with `-N`, the write side is shut down at
  stdin's end); `tools::nc::listen_target(&Options) -> Option<String>` (the `net.listen`
  target, `None` when the address is in 127/8).

- [ ] **Step 1: Write the failing tests:** `nc_parses_openbsd_subset` (`nc host port`, `nc -l
  port`, `nc -l 127.0.0.1 port`, `-u`, `-w 5`, `-z`, `-v`, `-N`; `-e`, `-c`, `-k`, port ranges
  and any other flag refused), `relay_copies_both_ways_and_honours_N` (over a fake stream),
  `relay_ends_when_the_peer_closes_with_stdin_closed`, `zero_io_reports` (`-z -v` prints `Connection to 127.0.0.1 80 port [tcp/*] succeeded!`;
  a refused port prints `nc: connect to 127.0.0.1 port 81 (tcp) failed: Connection refused`
  and exits 1), `listen_outside_loopback_asks_privd` (`listen_target` is `tcp:7000` for
  `-l 7000` (every address, as OpenBSD's `nc`) and `-l 0.0.0.0 7000`, `udp:7000` with `-u`;
  `None` for `-l 127.0.0.1 7000`).
- [ ] **Step 2–4:** fail, implement, pass, Sumi `cargo check`.
- [ ] **Step 5:** Standard review (Full if it changes how grants are asked or used), commit:
  `tools: add nc`.

### Task 11: `fetch`

**Files:**
- Create: `user-std/tools/src/http.rs` (URL parsing, request writing, response reading),
  `user-std/tools/src/bin/fetch.rs`; modify `specs.rs` (`FETCH`), `Cargo.toml`,
  `xtask/src/user.rs`

**Interfaces:**
- Consumes: `sumi_net::{resolve, TcpStream}`.
- Produces: `tools::http::Url::parse(&str) -> Result<Url, String>` (scheme `http`, host, port
  default 80, path); `tools::http::get<S: Read + Write>(s: &mut S, url: &Url, out: &mut impl
  Write) -> Result<Response, String>` where `Response { status: u16, location: Option<String>,
  bytes: u64 }`; `tools::http::fetch<S: Read + Write>(url: &Url, connect: impl FnMut(&Url) ->
  Result<S, String>, out: &mut impl Write) -> Result<Response, String>`, which follows up to
  5 redirects, each through `connect`; `tools::http::file_name(&Url) -> String` (the last path
  segment, or `fetch.out`).

- [ ] **Step 1: Write the failing tests:** `url_parses` (`http://example.com/`,
  `http://example.com:8080/a?b`, `http://10.0.2.2/x`; `https://…` refused with `fetch: https
  is not supported until phase 12 (TLS)`; `ftp://`, no host, a port over 65535 refused),
  `request_is_http11` (`GET /a?b HTTP/1.1`, `Host:`, `Connection: close`,
  `User-Agent: sumi-fetch/0.1`), `bodies_by_length_chunked_and_close`,
  `fetch_refuses_bad_responses` (Review Focus 3: no status line, a header block over 8 KiB, a
  negative or non-numeric `Content-Length`, a chunk size over 16 hex digits or not hex),
  `redirects_stop_at_five` (the sixth is `fetch: too many redirects`),
  `https_redirect_is_refused` (both through `fetch` with a fake `connect`),
  `no_file_name_saves_fetch_out` (owner's answer), `fetch_flags`
  (`-o file`, `-o -`, `-q`, `-T`; others refused).
- [ ] **Step 2–4:** fail, implement, pass, Sumi `cargo check`. A non-2xx final status prints
  `fetch: http://…: 404 Not Found` and exits 1, writing nothing.
- [ ] **Step 5:** Standard review, commit: `tools: add fetch`.

### Task 12: The guest checks

**Files:**
- Create: `user/testprogs/src/bin/httpfake.rs`, `user/testprogs/src/bin/ncpeer.rs`
- Modify: `xtask/src/net.rs` (a host HTTP server and its `guestfwd` at 10.0.2.101:80 in the
  check profile), `user/testconf/login-system.conf` (both services), `xtask/src/image.rs`
  (`web.test` in the login disk's `/etc/hosts`: 10.0.2.101 on x86, 127.0.0.1 on aarch64),
  `xtask/src/main.rs` (the tool steps for x86 and aarch64), `xtask/src/user.rs`, xtask tests

**Interfaces:**
- Produces: the host server (x86) and `httpfake` (aarch64) both answer `GET /hello` with `302`
  to `/page` and `GET /page` with `200` and the body `sumi fetch ok`; `ncpeer` as in
  *[plan]* decision 11.

- [ ] **Step 1: Write the failing xtask tests:** `tool_steps_follow_the_first_login` (the tool
  steps come after `NETCHECK_RESTART` on x86 and after the login on aarch64),
  `only_the_login_images_list_web_test`, `http_server_serves_the_redirect_and_page`,
  `check_profile_forwards_http` (the `guestfwd` for 10.0.2.101:80), and the step lists pinned.
- [ ] **Step 2: Implement** *[plan]* decision 11. x86 steps, each typed, then awaited as
  `checker  <program>  <line>` (and `<program> ended (…)`): `net` (`net0  up  …`,
  `settings: same as /etc/net.conf`), `ping -c 2 10.0.2.2` (`2 packets transmitted, 2 packets
  received`), `ping -c 1 10.0.2.15` (R3 and R7), `host web.test` (`web.test has address
  10.0.2.101`), `fetch -o - http://web.test/hello` (`sumi fetch ok`), `nc -l 127.0.0.1 7000`
  (`hello from ncpeer`), `net down net0` with the admin box and password (`settings: changed
  since boot; net save keeps them`), `net up net0` with the box, `net save` with the box
  (`settings: same as /etc/net.conf`), `net sockets -a` with the box (a row for `dnsfake`'s
  socket). aarch64 (no card): `host web.test` (127.0.0.1), the fetch,
  `nc -z -v 127.0.0.1 80` (`httpfake`) and `nc -l 127.0.0.1 7000`. Dropped, because ARM gets the
  card later in this milestone: `net` with `lo` only, and `ping -c 1 10.0.2.2` with no route
  (`ping: sendto: No route to host`, `ping ended (exit code: 2)`; the x86 login boot has it after
  `net down net0`). Both architectures also get the boot `fude-net`: `fetch` over files, much
  data through `nc`, a listen grant cancelled and granted, and Ctrl+C on `ping`, in Fude. The
  internet check (`fetch -o - http://example.com/` in `cargo xtask --arch x86_64 run`) is
  the owner's, per spec §8.
- [ ] **Step 3:** xtask's tests pass (`cargo test -p xtask --lib`, alone in the worktree).
- [ ] **Step 4: Guest run (owner's go first; take the QEMU lock):**
  `cargo xtask --arch x86_64 test --boots` and `cargo xtask --arch aarch64 test --boots`.
  Expected: the login boot passes with every tool step; record the frame counts and
  failures that also fail on main.
- [ ] **Step 5:** Full review (boot config), commit with the run's results in NET7/NET8 and
  the follow-ups: `test: check the network tools in the login boot`.

### Task 13: Documentation

**Files:**
- Modify: `docs/subsystems/networking/subsystem.toml` (`users = ["network-tools"]`, remove the
  users exclusion; `reference` += `"network-commands"`), the subsystem README
- Create: `docs/users/networking/network-tools.md`,
  `docs/reference/networking/network-commands.md` (one section per tool, each anchor its name)
- Modify: every networking page whose behaviour changed (network-settings, net-conf,
  net-service-protocol, sockets, netd, listen-grants, name-resolution, hosts-file,
  networking-changes, guest-network-checks), `docs/users/README.md` and
  `docs/reference/README.md` reading orders, NET4's port-0 wording (the follow-ups item),
  spec §1 (the fetch success item, owner's answer), §5.6 and §8 status; the admin pages say
  that a hand-fixed refused file is read only at the next `netd` start

- [ ] **Step 1:** read `docs/AGENTS.md` and each affected `docs/<audience>/AGENTS.md`;
  `cargo xtask docs affected --base 111fa1f1` lists the pages the milestone made stale.
- [ ] **Step 2:** write and revise the pages against the code at the milestone's last code
  commit; mark them `current` at that commit; bump any other page whose listed sources the
  milestone changed only after checking its claims (record the evidence in review).
- [ ] **Step 3:** `cargo xtask docs check`, `docs stale` (empty), `docs coverage networking`
  (every topic verified), `docs build`, only while no other session uses xtask.
- [ ] **Step 4:** Standard review (behaviour documentation; Full if it changes an invariant's
  meaning), commit: `docs: document the network tools`.

### Task 14: Fix wave and close

- [ ] The fix wave for every deferred minor; the follow-ups updated (settled and left, with
  reasons), including the follow-ups items this milestone settles: the refused-file
  overwrite (decision 2), `answer_ping` refusing the file (Task 3), the `NET_LISTEN` comment
  (Task 5), the leading-zero rule (Task 2) and the admin route that was only "edit and
  reboot" (Task 7). The invariants' As-of line; spec §8's status for milestone 4. Merging into
  main is a merge or fast-forward on the owner's word, with Full review for a merge commit;
  then milestone 5's plan (`std::net`).
</content>
</invoke>
