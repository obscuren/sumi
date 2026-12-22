# Phase 11 networking: follow-ups

Open items from milestones 1 (the `virtio-net` driver), 2 (`netd`), 3 (`dnsd`), 4 (the
network tools) and 5 (`std::net`) and their reviews. Each names where it belongs. What the last
two left open is under "Left by milestone 4" and "Left by milestone 5". Spec:
`docs/superpowers/specs/2026-12-19-sumi-phase11-networking-design.md`; plan:
`docs/superpowers/plans/2026-12-19-sumi-phase11-networking.md`.

## Planned work, outside milestone 1

- **`virtio-blk` and `virtio-gpu` onto `VirtioCommon`'s feature helpers.** Milestone 1 added
  `offered_features` and `accept_features` to `sumi-rt`'s driver module and used them only in
  `virtio-net`, so it touched neither of the drivers the graphics work was changing then.
  Move both.
- **ARM** (closed in milestone 4 Task 16; its guest runs passed on 22 December 2026). The machine has x86's card at
  slot 7, the kernel's ITS table has its requester, `drivers-arm.conf` has the section, and both
  architectures run the same boot steps. Only `boot-check`, whose boot module has no driver for
  one, and the HVF probe, whose guest never runs, keep `-nic none`.
- **The fence before a notify in `virtio-blk` and `virtio-input`.** `virtio-net` orders a
  queue's index write before its notify with a release fence since milestone 4 Task 16
  (`Device::notify`): on aarch64 nothing else orders a write to memory before one to the
  device. The other two have none (`virtio-blk`'s `Mmio::write16` to its notify address, and
  both of `virtio-input`'s). Add it with the move onto `VirtioCommon`, or in it. The fence is a
  `dmb ish`, which is right for QEMU's device; whether real ARM hardware needs a stronger one is
  not known.
- **Checksum offload** (`VIRTIO_NET_F_CSUM`, `GUEST_CSUM`) and other offloads: none are
  negotiated, so the header `netd` writes stays all zeros. Revisit if throughput matters.
- **NET1 for every `/dev/net*`.** The rule names `/dev/net0`. Generalise it before a second
  card exists.
- **Listen grants reach `Bind`.** Milestone 2's plan must say how a grant from
  `services.conf` or `privd` reaches a socket's `Bind` (spec §5.3, NET5). Settled in milestone
  2 Task 8: first as "the socket is made by `Socket` on the grant's connection; `Bind` carries
  no handle"; after the owner's 2026-12-20 ruling (`handle_info`, H9) the grant's end travels
  in `Bind`, `netd` recognises it by its peer id and hands it back in the reply (NET4).
- **`privd`'s wording** (closed in milestone 2 Task 11): its `main.rs` docs and `grant_net`
  now say a net grant is the client end of a grant channel whose other end `netd` keeps, a
  listen grant shown in `Bind` and handed back, a configure grant taking `Configure`.
- **A handed-back grant whose reply waits.** While a socket's outbox is full the shown grant
  waits with its reply, so the holder is without it until it drains its control channel; a
  socket that closes first has it closed. Acceptable (only the holder's own socket holds it
  back); noted for the guest check.
- **`devd`'s `stop_wait` on ARM** (closed in milestone 4 Task 16): 14 in every configuration
  that sets it, for ARM's seven drivers with the GPU, and `devd` reserves 2304 frames and
  4.25 MiB (V5).
- **How a person lists every app's sockets** (closed in milestone 4 Task 5): `net sockets -a`
  asks `privd` for the action `net.sockets`, which returns a snapshot, as `processes.list` does
  for `ps -a` (owner's answer of 21 December 2026).

## Milestone 2 Task 8: noted, not changed

- (Closed in Task 11.) A failed `/etc/net.conf` save used to reply `OK` and leave
  `net.conf.new` behind; now it changes nothing, is answered `UNAVAILABLE` and leaves no
  `net.conf.new` (NET5).
- The save runs synchronously in `netd`'s loop (write, sync, rename); acceptable because only
  an administrator saves, rarely (since milestone 4 only `net save` writes).
- (Closed in milestone 4 Task 2.) A malformed or commented `/etc/net.conf` is overwritten on the first `Configure` (`netd`
  writes the settings it runs with, which for a refused file are the defaults; comments go).
  With ruling R2 only `net save` writes the file, and it is refused while the file read at
  start was refused. A save still drops the comments of a good file.
- Remembered `privd` approvals are keyed by action, so `remember=5m` on `net.listen` covers
  any port for those 5 minutes, not just the one approved. Ruled 21 December 2026 (R4): per
  target, milestone 3. Settled (milestone 3 Task 6): `devices.restart`, `net.listen` and
  `net.configure` are remembered per target.

## For the first guest run (after the rebase onto main, 20 December 2026)

- Every x86 normal-style boot now requires `NET_BOUND` and `NET_UP`; the rescue and
  export-disk boots start `virtio-net` beside `blk1` without checking for it.
- `virtio-net`'s `reserve_kernel_bytes` went from 512K to 256K so that `devd`'s 4 MiB still
  covers x86 with the GPU (a reserve guarantees memory and caps nothing). Measure the
  driver's kernel memory in the first guest run and raise it, with `devd`'s, if it needs more.
- `kura::tests::sync_retries_when_full` (xtask) fails with `NoSpace` on this Mac, on main
  too; not a networking test.
- Optional: match the card as `pci:1af4:1041@00:07.0`, as main now does for the disks.

## From the first guest run (milestone 2 Task 10)

- The guest step "driver restart mid-transfer" is left out of `netcheck`: a restart needs
  `/admin/devices`, which D6 keeps from every test program in the login configuration.
  Ruled 21 December 2026 (R1): a one-time `privd` restart grant for `virtio-net`, through a
  policy line in the login test configuration, built in milestone 3; D6 stays. Milestone 3
  (plan decision 2) found that `privd` has no box-less policy and `netcheck`, a service, has
  no session to ask from, so the grant goes through the admin box as `LOGIN_ADMIN_BOOT`'s
  `i8042` restart does: Task 9 wrote it and ran it in the x86 login boot of 21 December 2026 (passed): `netcheck` keeps a transfer through
  the host echo going from `netcheck: transfer started` until `net0`'s `driver_restarts`
  grows (at most 240 s), while the x86 login boot's steps, right after `test logged in on 2
  (session 1)`, type `devctl restart virtio-net` and the password in the box (`privd`:
  `devices.restart virtio-net for test: granted (password)`); then `netcheck: driver
  restart mid-transfer ok` and `netcheck: done` (the run: transfer started at 4.3 s, login at 9.7 s, grant at 12.6 s, `devd virtio-net crashed (killed); restart 1 of 5 in 100 ms`, `checker devctl  restarted virtio-net`, done at 15.0 s; `!grant_gone` held, no `FAIL` line). No ARM step (no card). The owner approved decision 2 on 21 December 2026, and spec §3 and §8 and the master
  plan now say so. Since that run, `netd` keeping TCP across a driver restart is also guest-tested (NET7).
- The network stack took the login boot to 108 174 frames on x86 and 108 485 on aarch64:
  `ROOT_FRAMES` and `ROOT_FRAMES_FLOOR` went to 108 000, and the Doom boot's floor estimate
  to 106 400, still unmeasured (the owner's `cargo xtask doom-boot` would measure it).
  After the rebase onto main (phase 9.11 K1) the login boot read 107 830 on x86 and 108 146 on
  aarch64, main's own additions to the image: both went to 107 000, the Doom estimate to 106 000.
- `netcheck` runs in every boot of the login image (the Doom boot included); only the login
  boot has the forwards, so the others log `netcheck: FAIL … ` and `netcheck crashed (exited
  with 1)` by design. Still so after Task 11 (see below).
- `dnscheck` (milestone 3 Task 9) also runs in every boot of the login image. In a short boot
  (a shutdown boot, say) it can still be waiting on a DNS answer when the boot stops, and is
  then killed at stop: `dnscheck did not stop within 2 s; killed`. `dnsfake` never exits, so
  every stop of a login-image boot logs `dnsfake did not stop within 2 s; killed` and takes
  about 2 s longer. Harmless, by design. The
  Task 9 guest run (21 December 2026) took the login boot's root job to 107 799 frames on x86
  and 108 114 on aarch64: the floor of 107 000 holds, so no frame floor changed (V5). Boots
  that failed in that run, and what is known of each:
  - graphical-hd (x86), terminal and terminal-hd (both): screen-pixel timeouts (graphical-hd
    at step 150, the terminal boots at step 49), logged as `timed out waiting for screen
    pixels` rather than as `boot failed` (they did count as failures; since the fix wave,
    Task 10, xtask prints `<name> boot failed: …` for them too). The x86 re-run after review (the restart's `Await`,
    21 December 2026) showed the same three, unchanged; aarch64 was not re-run. Task 9
    touches no graphical or terminal path; the cause is not established.
  - login-persist (both) and rescue-export, rescue-export-pool (aarch64): the same failures as
    in milestone 2's runs (`kura.clean … failed (Kura plan rejected)` at step 68;
    `cannot start virtio-blk1: device: Invalid`). The first x86 run stopped earlier, at step
    54 (no serial line for 60 s); the re-run failed at step 68 as before.
  In the x86 re-run every other boot passed, the login boot with the restart typed after
  `netcheck: transfer started` (4.1 s, restart granted 13.1 s, `done` 15.3 s).

## Left by the milestone 2 fix wave (Task 11)

- `/etc/net.conf` on Kura is written only by reading so far: with the fix wave's rule (a
  `Configure` whose file cannot be saved changes nothing and is answered `UNAVAILABLE`), an
  unwritable `/etc` or a read-only Kura pool (which boots normally, owner's ruling) refuses
  every `Configure`, `net up` included. Ruled 21 December 2026 (R2): changes last until
  reboot and only `net save` writes the file, so a read-only system still changes its
  network and only the save fails. Built in milestone 4 Task 2. The failed save is a host test
  only.
- (Closed in milestone 5.) `Net::open` and `Net::status` take a deadline. A UDP socket's stored
  error is told once, and the socket goes on. It was sticky before.
- sumi-proto test helpers: the ordinal-uniqueness scan misses decimal and computed
  ordinals, and `check()` is O(n²) on 65 KB messages (slow in debug); shared by every
  protocol's tests, left.
- (Closed in milestone 5: a passing error is reported as itself, and `Reset` now needs `netd`'s
  word or `netd` gone; host test `a_passing_error_is_not_a_reset`.) sumi-net `end_verdict` reads any failed control-channel read as a reset; only
  `PeerClosed` marks `netd` gone, so a passing error (say `NoMemory`) on a stream's end is
  reported as `Reset` for that one socket. Documented on the function; revisit with std::net.

Task 11 settled the review minors it could settle in code and docs (NET3 to NET7, C6, C7, H9,
T10 and V5 say what changed). Left, each with its reason:

**Owner calls, ruled 21 December 2026** (spec §3, R1 to R9; each built in the milestone
named; R1 and R2 are recorded in the sections above):
- **Settled (milestone 4 Task 3): answering pings (R3).** smoltcp is built without `auto-icmp-echo-reply`, so
  `netd` answers no echo request, not even on 127.0.0.1 (NET8). Ruled: answer unless
  `answer_ping = no` in `/etc/net.conf`, default yes.
- **Settled (milestone 3 Task 6): remembered approvals name their target (R4).** `remember=5m` on
  `net.listen tcp:8080` grants any protocol and port without a box for 5 minutes, as
  `devices.restart` does for any driver. Ruled: a remembered approval covers only its exact
  target, for both actions.
- **Settled (milestone 4 Tasks 2 and 7): a DHCP renew (R5).** `net dhcp net0` while `net0` is on DHCP changes nothing
  (no file, no new lease). Ruled: `net renew net0`, a request of its own; `net dhcp` stays a
  no-op there.
- **Settled (milestone 3 Task 8): services stranded by a `netd` restart (R6).** A running service's grants die
  with `netd`, and nothing grants them again until the service restarts (NET4). Ruled: the
  service exits when its grant's other end closes, and `init`'s restart policy brings it back
  with fresh grants. Built: `sumi_net::grant_gone` tells a listening service its grant's
  other end has closed (host-tested; the login boot's `netcheck` checks it stays false while
  `netd` runs). Later design talk (owner's request): `init` restarting the services
  that depend on a restarted one (Erlang's `rest_for_one`, systemd's `PartOf=`, QNX's HAM),
  to raise when `dnsd` or `sshd` work starts.
- **Settled (milestone 4 Task 4): connecting to `net0`'s own address (R7)** went out on the wire instead of
  being delivered locally. Ruled: deliver it through `lo`, as every other system does.
- **Settled (milestone 4 Task 6): the desktop terminal's view lacked `/svc/net` (R8).** Programs
  run there had no network. Ruled: keep it and `/svc/dns` (`user-std/appd/src/terminal.rs`), as console sessions do. Later desktop question: a
  per-app network permission for other graphical apps.
- **Settled (milestone 3 Task 7): `handle_info` leaks two small things (R9)** (H9's reasoning, Zircon-like):
  the kernel-wide end id counter shows the system's rate of channel and stream creation, and
  a `TRANSFER`-only job handle tells the job or app id that `job_info` gates behind `READ`.
  Ruled: the counter stays as documented; a job's id is told only with `READ`. Built: without
  `READ` a job handle's id reads 0 (H9; the ktest `handle_info_hides_a_job_id_without_read`
  passed on x86 and aarch64).

**Left for later, with the reason:**
- `sweep_accepts` makes three system calls per pending accept per round; bounded by the
  backlog (at most 32), so only a cost.
- A connect to a 127/8 address other than 127.0.0.1 fails only after the 75 s connect
  timeout instead of at once; only a slow failure, nothing is reached.
- UDP over `lo` carries at most 16 KiB per datagram (the socket buffer), not the protocol's
  65 507 bytes; a limit on loopback datagrams' size only.
- A UDP socket's peer set (at most 64 entries) is not charged to its app's heap share
  (spec §5.3); bounded per socket, so small.
- `/etc/net.conf` checks: `net01` and `net00` are accepted as keys but match no interface, and a
  /0 prefix is accepted. Neither opens a way in (NET4 still asks a grant); they only make a
  setting that does not work. (A gateway that is not another machine on the address's own network
  is refused since milestone 4's fix wave.)
- `netd` does not check what kind of object a client hands it as a control channel; it only
  writes its own replies there and answers only requests, so nothing loops (stated in NET5, a
  trust assumption rather than a check).
- `net::MAX_IFACES` is 4 in the status reply; 16 would cost nothing. Raise it, a wire change,
  before a second card.
- `privd`'s `net.listen` parser reads `tcp:022` as port 22, where `sumi-config` now refuses
  a leading zero. Harmless (the same port); align it at the next `privd` change. Settled (milestone 3 Task 6): `privd` refuses a leading zero too
  (`net_listen_refuses_leading_zeros`).
- `netcheck` still runs in every boot of the login image (see above). Cleaner would be a
  login-boot-only image variant or a boot switch with exit 0 for "not asked"; it needs an
  image or configuration change.
- No `doctor` check for device ROMs: another PCI device with a default ROM (another NIC,
  `virtio-vga`) on the shared QEMU build needs `romfile=` or `rombar=0` too. Only a rule in
  `xtask/src/net.rs`'s docs today.
- The login boot, on either architecture, is tried again (three tries in all) only when QEMU exited before the
  guest printed a line (`qemu_never_started`: most likely the `hostfwd` port was taken), and
  each such try is printed. A failure the guest took part in is reported at once. The check
  does not read QEMU's own error (its stderr goes straight to the terminal), so a QEMU that
  fails to start for another reason also costs two more tries before it is reported.
- `consoles_fit_the_memory` checks `services.conf` against `ROOT_FRAMES` (107 000), while the
  x86 normal boot has 106 671 frames (V5). Check the normal boot against its own measured
  number.

## Settled in milestone 3

- **Random ephemeral ports** (Task 1; milestone 3 plan, decision 3). Ephemeral ports ran in
  order from one random start, where RFC 6056 prefers per-connection randomness, and NET9
  asks for a random source port per DNS query. `ports::Ephemeral::next` now draws each port
  at random in 49152–65535 (RFC 6056's simple random selection, a xorshift64* seeded once
  from `random_get`), probing upward past ports in use; `ephemeral_ports_are_not_sequential`
  pins it.
- **The fix wave (Task 10).** `dnsd`: `wire::Drop` is `Rejected`;
  `NoSuchName` carries no TTL (always 30 s); local answers (`localhost`, `/etc/hosts`, the
  cache) never wait on asking `netd` for servers (`Resolver::local` then `query`); the
  reopen wait is `Backoff` (1, 2, 4 … 32 s); a failed watch on `netd`'s connection lets
  `netd` go (pending queries answered `UNAVAILABLE`) with a trouble line naming the error,
  and the reopen wait is not started again, so a watch that keeps failing backs off to 32 s; a socket's inbox is drained fully, `SOCKET_BATCH` capping only
  what the channel brings. `sumi_net::resolve`: tests for `dnsd` closing mid-call and for
  nothing leaked when the open or call fails. `netd`'s config text uses `dotted()`. The
  supervisor refuses a `net_listen` grant for job id 0 (a handle without `READ`, H9).
  `privd`'s R4 test also checks `run-as-root` stays remembered by action. `init` checks at
  build time that the graphical session's view keeps `/svc/net` and `/svc/dns`. xtask
  reports a check's error as `<name> boot failed: …`. Docs: NET4, NET5, NET9 and `privd`'s
  entry name their tests and rules; ruling R8 now covers `/svc/dns` too.
- **Left from milestone 3, with the reason.** `dnsd` reads `/etc/hosts`'s size and
  modification time on each request, with no deadline (a hung `/etc` server would stall
  it; the system has larger trouble then), and on a server that reports no modification
  time a same-size edit is missed (`stdfs` and `kurafsd` both report one). `open_socket`'s
  bind, connect and send wait up to 500 ms per socket in turn, so a slow `netd` can delay
  the loop by that much per query in one pass. The query ids and ports come from
  xorshift64*, not a cryptographic generator (decision 3). The fix wave's program changes
  to `dnsd`, the supervisor's id 0 refusal and `init`'s view check ran in no guest boot of
  milestone 3. The changed `dnsd` has run since, in milestone 4's boots of 22 December 2026
  (NET9 says which of its paths did not).
  `sumi-args`' `command_help_has_sections_and_fits_the_console` fails in a default-members
  run; phase 11 does not change the crate (`git diff main...claude/phase11-m3 --
  crates/sumi-args` is empty), so the failure comes with main. `consoles_fit_the_memory`
  counts the first stage's services against the memory but not the second stage's (`netd`,
  `dnsd` and the rest), so it does not see what the network services add; it fails on the
  base too (on `desktop.conf`, 74 826 frames of 91 008). Counting the second stage belongs
  with the frame check of the normal boot (the item above, V5). A CNAME chain that ends with no address is `NOT_FOUND`
  (NODATA, RFC 2308), as spec §5.5 says: the fix wave tried failing the try instead, and
  review kept the spec.
- **Found while writing the networking reference (milestone 3 close).** Each is documented
  on its page as the code behaved then. Milestone 4 settled (1), (2) and (3): `answer_ping` is
  read, only `net save` writes the file and it refuses after a refused file, and leading zeros
  are refused in every address. (1) `answer_ping = …` (ruling R3) is not parsed
  yet: `netd` reads it as an unknown interface and refuses the whole `/etc/net.conf`, so
  `net0` falls back to DHCP; R3 in milestone 4 adds it. (2) Once `netd` has refused a
  hand-written `net.conf`, it holds the defaults, and the next changing `Configure` writes
  the defaults plus that change over the file; R2 in milestone 4 (written only on
  `net save`) removes the overwrite, and `net save` should refuse while the file it read was
  refused. (3) `net.conf` reads `010.0.2.15` as 10.0.2.15, while `/etc/hosts` refuses
  leading zeros and skips the line; worth one rule for both (owner's call, milestone 4).
  (4) `Resolve`'s `timeout_ms` above 12 s changes nothing: a query makes at most three
  servers × two rounds × 2 s of tries, below `TIMEOUT_MAX_MS` (30 s).
- **Found while writing the other networking pages (milestone 3 close).** Documented as the
  code behaved then; none changes a contract. Settled in milestone 4: the `NET_LISTEN` comment,
  the administrator's route (`net`, `ifconfig` and `nc -l` ask `privd`) and NET4's wording on
  port 0. The rest stands. The doc comment on `NET_LISTEN` in
  `crates/sumi-proto/src/privilege.rs` still says a socket made on the grant may bind; since
  the 20 December ruling the grant is shown in `Bind`. `privd` remembers an approval only in
  text console sessions (a graphical session always asks), and every grant restarts the
  5-minute window; the spec does not say either. No shipped program asks for `net.configure`
  or `net.listen`, and `sudo` views lack `/admin/net`, so editing `/etc/net.conf` and
  rebooting is the only administrator route until milestone 4's `net`. Spec §5.1 says `netd`
  unmaps the old pool on a driver restart; it never maps it (`vmo_read`/`vmo_write` through
  `Sys::pool_*`). NET2's "Where" names `Pool::new`; the driver goes through `Nic::attach_pool`,
  which runs the same checks. `netraw`'s module doc says a pool is answered only `OK` or
  `INVALID`; `attach_pool` passes other statuses on. The QEMU lock (`mkdir
  .superpowers/qemu.lock` in the primary checkout, with an owner file) is a working
  convention recorded only in the guest-checks page. NET4 says a TCP bind on port 0 outside
  loopback "still needs a grant"; since no grant can name port 0 (`may_bind`, `Grant`,
  `privd` and `net_listen` all refuse it), it is always refused, and NET4 should say so the
  next time the invariants change.

## From milestone 4's guest runs (Task 12, 22 December 2026)

The network tools' checks (`xtask/src/net_tools.rs`) ran once on each architecture, on this
Mac, whose default architecture is aarch64: `cargo xtask test --boots` (aarch64, 1 086.7 s) and
`cargo xtask --arch x86_64 test --boots` (x86, 942.6 s; without `--arch` the command does not
test x86 here). Both ended with exit 1 because of the failures listed below; none is in a step
Task 12 added.

- **Passed on both:** the login boot (62.1 s on x86, 45.0 s on aarch64), the new `fude-net`
  boot (45.5 s and 54.1 s), `graphical` with `ping` and `host` in a Suzuri window (D7j), and
  every boot not named below. The x86 login boot runs all six tools, and the changes
  behind the admin box; `fetch`'s two connections, one after the other over QEMU's one
  `guestfwd`, both worked. The aarch64 login boot has no card: `host`, `net sockets`, `fetch`
  and `nc` ran over loopback. `fude-net` is loopback only, on both.
- **Rulings with guest evidence now** (x86 login boot unless named): R2 (a change is `changed
  since boot` until `net save`), R3 (`pings: answered`; the setting `no` is a host test), R5
  (`net renew`), R7 (a `ping` to 10.0.2.15 is answered), R8 (`graphical`, both architectures).
  The details are in NET4, NET5 and NET7 to NET10.
- **Frames.** The login boot's root job has 107 741 frames on x86 and 108 052 on aarch64, 58
  and 62 fewer than in milestone 3's run (107 799 and 108 114). The floor of 107 000 holds, so
  no frame floor changed (V5); 741 frames are left above it on x86.
- **Failures on both architectures:**
  - terminal and terminal-hd: `timed out waiting for screen pixels` at step 49 (`loan.ppm`), as
    in milestone 3's runs. Cause not established.
  - login-persist: step 68, `kura.clean approved cleanup for shelltest: failed (Kura plan
    rejected)`, as in milestones 2 and 3.
- **Failure on x86 only:** graphical-hd, `timed out waiting for screen pixels` at step 153
  (`source.ppm`). It is milestone 3's step 150: Task 12 added three steps before it. Cause not
  established.
- **Failures on aarch64 only:** rescue-export and rescue-export-pool, `cannot start
  virtio-blk1: device: Invalid`, as in milestones 2 and 3. Both passed on x86.
- **Failure seen on aarch64 only, but not a fault of aarch64:** graphical-hd, `admin box: bare
  desk behind the dialog: 0 of 1603680 pixels differ from the desk`. `dispd` logged `dialog
  backdrop: no memory, desk shown` at 1920x1200, so it could not get the memory for the copy of
  the desktop (D7j); which limit it met is not established. By the coordinator's comparison,
  milestone 3's aarch64 capture of 21 December shows the same bare backdrop, so it is older
  than milestone 4. The same `no memory` line is in the log of desk-hd on both architectures,
  which passes with it, and x86's graphical-hd stopped before its admin box, so it did not get
  that far. It belongs to the desktop work.
- **Left out, with the reason:**
  - `ping` across a restart of `netd`. Ruled out: a session can restart `netd` only with
    `net up` on a machine without a card (`netd` exits, and `init` starts it again), and every
    boot of xtask's that runs `netd` has a card since Task 16. The host test `run_outlives_netd` (tools) covers
    what `ping` says, its numbers and its exit code, over a stand-in for the network. No test
    covers the real client opening a new echo socket after the reset
    (`user-std/tools/src/ping.rs`, `Client`); sumi-net's `netd_gone_is_reset` and
    `only_peer_closed_means_netd_gone` cover the reset itself for TCP and UDP sockets only.
  - The plan's two aarch64 steps without a card (`net` with `lo` alone, `ping` with no route):
    dropped, because ARM has the card since Task 16. The x86 login boot has `ping`
    with no route, after `net down`.
- **Changed after these runs (fix round 1), and run since:** every change to `net0` in the login
  boot also waits for what `netd` logs as it makes it, since a `net renew` that did nothing would
  have shown the same; `fude-net` lists the socket of its granted listener; `ncpeer` serves until
  stopped. With Task 15's `only` steps they passed later on 22 December 2026: on x86 in a full
  run (845.2 s; login, `fude-net` and `graphical` among the boots that passed), whose only
  failures were the four x86 ones above (graphical-hd step 153, terminal and terminal-hd step 49,
  login-persist step 68); on aarch64 in `fude-net`, `fude-views`, `fude-ps`, `fude-jobs`,
  `fude-libs`, `fude-keys` and the graphical login, each run alone. The aarch64 login boot was
  not run again. `httpfake` and `ncpeer` do not read their `STOP`, so every stop of a
  login-image boot kills each after its `stop_wait` of 1 s.
- **Still unproven in a guest:**
  - `fetch` or `net save` on a full disk, and `net save` with a read-only `/etc` (R2; a host
    test covers the refusal).
  - A saved `/etc/net.conf` read by a later start of `netd` (NET5): the login boot saves twice,
    and no boot shows what the next start makes of it.
  - A listener that `privd` granted, reached from outside the machine: `nc`'s peer came over
    loopback.
  - A DNS query on the wire through `net0` (NET9), and a fetch from the internet, which is the
    owner's check (spec §8).

## From milestone 4's runs with the ARM card (Task 16, 22 December 2026)

- **aarch64** (`test --boots`, 961.5 s): the login boot, now with the card, passed in 61.3 s, with
  the driver restart mid-transfer, `fetch` through the `guestfwd` and every change behind the
  admin box. Its root job had 108 048 frames. `fude-net`, the graphical login, the shutdown and
  the Kura boots passed. `boot-check` passed, and `ktest all` with 467 tests.
- **x86** (`test --boots`, 897.4 s): every boot passed but the four named above for it.
- **The failures are the ones listed above** for each architecture, and no new one.
- **No boot covers `netd` without a card any more.** `netcheck` and `dnscheck` last took their
  no-card form in Task 12's aarch64 run; host tests cover it now.
- **Not run in these runs**, because they came with or after the fix wave (`96396f59` to
  `a5a6cea4`): `nc -z` without `-v`, `net static` and a ping with no route, `net dhcp`,
  **Ctrl+C** on `fetch`, and the ten pings to an absent address (Task 17). They have run on
  both since (next section). The refusal of an unusable gateway and
  `ifconfig`'s changes have run in no guest.

## From milestone 4's final runs (22 December 2026)

**The boots**, `test --boots` with the final code (`9c132226`):

- **aarch64:** 911.3 s, 43 boots passed, among them the login boot (81.1 s) and `fude-net`
  (71.4 s). Six failed: rescue-export, rescue-export-pool, terminal, terminal-hd, login-persist
  and graphical-hd.
- **x86:** 836.8 s, 45 boots passed, among them the login boot (82.1 s) and `fude-net` (67.0 s).
  Four failed: graphical-hd (step 153), terminal and terminal-hd (step 49) and login-persist
  (step 68). `terminal` said `monitor timed out` this time, not `timed out waiting for screen
  pixels`.
- The failures are those of the earlier runs, and none is in networking.
- On both, the login boot ran the steps of the fix wave and of Task 17: ten pings to 10.0.2.99,
  all lost, none refused, exit code 2, and the `fetch` from 10.0.2.101 right after; `nc -z`
  without `-v`; `net static` without a gateway, `No route to host` for 8.8.8.8, and `net dhcp`
  with its lease; the driver restart in mid-transfer. `fude-net` ran **Ctrl+C** on `fetch`.
- No lease in these runs has a gateway outside its network, so `9c132226`'s own change is tested
  on the host only.

**The kernel tests** ran earlier that day, before `9c132226`, which changes only `netd`:

- aarch64 at `9502bcf4`: `ktest all` passed 467 tests, and `boot-check` passed.
- x86 at `89c8b52e`, with the host test fixed in `8a0cbde9`: the full
  `cargo xtask --arch x86_64 test` passed 468 in the full kernel boot, besides the boots of a
  single test. Two host tests of `sumi-config` were left out by hand. See "The checks" below.
- An earlier try stopped at `sumi-args`' `completion_matches_parser`, which still expected 37
  commands where 43 exist with the six network tools. `8a0cbde9` fixed it.

## Left by milestone 4

**For the owner:** a `fetch` from the internet (spec §8), which no test run does: the test
machines have no way out.

**For milestone 5 (`std::net`), all closed there:**
- (Closed: both are on `std::net`, and only the thin programs changed.) `nc` and `fetch` move onto `std::net` as its first real users (owner's decision, 21 December
  2026). Only the thin programs change: the logic behind `tools::nc::relay` and
  `tools::http::fetch`, with its connect closure, stays.
- (Closed: a plain `bind` looks through the program's start grants, and `nc -l` shows the one it
  asked for with `bind_with_grant`.) The milestone's plan must settle how a listen grant reaches `std::net`, for `nc -l` outside
  loopback.
- (Closed: `split()` is removed. Every socket call takes `&self`, so threads share a socket.)
  `split()` in `sumi-net` is right for `nc` but not `std::net`'s shape: the receiver owns the
  control channel, so addresses, options, `try_clone` and a shutdown from another thread are out
  of reach afterwards. The plan decides, and removes `split()` if nothing uses it once `nc` has
  moved.

**When KuraFS stage 7 merges into main** (from a trial merge with milestone 4). Closed: it was merged
on 22 December 2026 (`d2fd17e0`), with these points met:
- `kernel/src/arch/aarch64/its.rs`: one comment conflicts.
- `its/layout.rs` is added on both sides. Keep both rows (the network card and the export disk):
  length 6, the second new row at index 5, so its test's `4`/`12288` becomes `5`/`13312`. Keep
  milestone 4's comment about seven device ID bits.
- Text conflicts in xtask: `arm_boot`, `qemu`, `image` and `kura`.
- Milestone 4's numbers for `devd` must win: 2304 frames, 4352 KiB and a stop wait of 14 s.

**The tools:**
- `nc` cannot see a reset that comes after the peer has ended its side: `sumi-net` has no call
  for it.
- `fetch` writes straight to a name that does not exist yet, as FreeBSD's does. A failed or
  interrupted run removes that name, so a file that another program put there meanwhile is
  deleted. The alternative is to always write `.fetch.*` and rename it.
- `net dhcp` cannot name DNS servers: `Setting::Dhcp` in the protocol carries none, so servers set
  by hand are dropped. It needs a protocol change.
- `netd`'s status does not tell a missing link from an interface taken down. So `net dhcp` can
  only name both, and says when `net up` helps (`not_up` in
  `user-std/tools/src/net/change.rs`, `fac294ca`).
- (Partly closed in milestone 5: `std::net` waits and tries again, so `nc -u` drops nothing for
  want of room. The protocol still has no way to wait for it.) A program sends one UDP datagram at a time into 16 KiB per socket, and at most 32 of them, so
  about 11 full-size ones fit before `BUSY`, and `nc -u` drops what does not. The protocol has no way to wait for room.

**`netd`:**
- (Closed in Task 17 of the additions plan, `9502bcf4`.) A machine that answered no ARP held up
  the new neighbours of every program. It was older than milestone 4. `netd` finds next hops
  itself now (NET11). Its guest step passed on both architectures on 22 December 2026.
- A connect to a machine that answers no ARP ends only by its own timeout, after 75 s. `netd`
  could say `Unreachable` once it has given the machine up, after 3 s.
- A lease whose gateway is outside its own network, as some providers give with a /32, is applied,
  but without the gateway, which is logged and shown nowhere else. Such a network has no way out
  from Sumi. That the status shows none (`9c132226`) is tested on the host only: the lease of the
  test boots names a gateway inside its network.
- **For the owner:** a hand-written `/etc/net.conf` with a gateway outside its network was
  accepted before milestone 4. It is now refused whole at the next boot, and `net0` falls back to
  DHCP. Without a DHCP server the machine has no address until the file is fixed.
- The rules for an address, a prefix and a DNS server exist twice: in
  `user-std/tools/src/net/parse.rs` and in `user-std/netd/src/conf.rs`. They belong in
  `sumi-proto`.
- `device.rs` and `echo.rs` repeat the header offsets that `frames.rs` has.
- Not tested, and thought unlikely: a machine on the LAN that sends SYNs from invented addresses of
  the network to a program that listens may use up that program's share of next hops without an
  answer (32). Its packets to other new hops are dropped meanwhile.

**The checks:**
- `httpfake` and `ncpeer` do not read their `STOP`, so each stop of a login-image boot kills them
  after 1 s.
- The checks of the login disk's `/etc/hosts` in `image.rs` and `main.rs` compare only its
  beginning, so an extra unrelated line passes.
- **A plain `cargo xtask --arch x86_64 test` stops at the host tests and never reaches QEMU**, on
  main too. `sumi-config`'s `consoles_fit_the_memory` and
  `desktop_is_optional_and_only_windowd_keeps_registration` fail, because the desktop's memory
  budgets have moved. In the first, `desktop.conf` takes 74 826 frames and the test wants 16 384
  more for the other services: 91 210, which is 202 over its floor of 91 008. In the second,
  `appd` has 3088 frames (`user/testconf/desktop-clients.conf`) and the test expects 2064.
  Since KuraFS stage 7 (`7c65adab`) xtask's `no_uid_gates` fails too, on main as well: it finds a
  comparison of a uid with 0 in `private_file` in `crates/sumi-kurafs/src/pool/compat/data.rs`.
  aarch64's full `test` stops the same way, but has `ktest all` besides. x86 has no other command for all its
  kernel tests, so they need a run with the two left out until the budgets are settled.

**Other programs, seen on the way:**
- Fude's `launcher.rs` starts its errors with `only:` also when a rule of `always` narrowed the
  program and nobody typed `only`.
- `dispd`'s `adminbox.rs` has its monograms in a list written by hand after
  `sumi_abi::SYSTEM_IMAGES`, and its test another. A new system program shows `?` until both are
  extended.

**The documentation:**
- (Closed in milestone 5.) The phase 11 row of the roadmap in
  `docs/superpowers/specs/2026-12-06-os-design.md` was out of date since milestone 3.
- `docs/users/networking/network-tools.md` has no picture of the admin box, though its guidance
  asks for real screenshots. No capture in the repository fits: the pictures under
  `docs/screenshots/` and `docs/users/kurafs/assets/` do not show the box, and
  `13-admin-prompt.png` of the desktop mockups is a drawing. Take one from a guest run that asks
  for `net.configure`.

**Not networking, but seen in these runs:** the screen-pixel timeouts of `terminal`, `terminal-hd`
and x86's `graphical-hd`, the bare desk behind the admin box at large sizes (`dialog backdrop: no
memory, desk shown`), `login-persist`'s step 68 and aarch64's rescue-export boots. All are older
than milestone 4. The sections above describe them.

## Left by milestone 5

- **The final guest runs** (22 December 2026, `4ad9f760`): aarch64 `test --boots` 1035.4 s and
  `ktest all` (473 passed), x86 the full `test` 1255.2 s (474 kernel tests, and its boots of a
  single test). The login boots passed with every case of `stdnet`. The same boots failed as in
  milestone 4, at the same steps. The x86 run left out the two host tests of `sumi-config` that
  fail on main (`consoles_fit_the_memory`,
  `desktop_is_optional_and_only_windowd_keeps_registration`).
- **The same runs with KuraFS stage 7 merged in** (22 December 2026, `aaa8a993`): aarch64 1130.5 s,
  x86 1345.3 s, without those two host tests and `no_uid_gates`. The kernel test totals were the
  same and every case of `stdnet` held. Three boots failed on each: graphical-hd, terminal and
  terminal-hd. login-persist, rescue-export and rescue-export-pool now pass, so their older
  entries in this file are closed.
- `login-persist` types into the menu of `kura restore` after fixed pauses. On a busy machine it
  stopped there once (step 54, aarch64, `712e637f`), and not in the quiet run. Let the script wait
  for the menu instead.
- `netd` drops an `Accept` without an answer if its buffers cannot be charged
  (`user-std/netd/src/sockets.rs`, after `release_buffers` in the accept loop). It cannot happen
  today, as the same amount was released just before. Answer it with an error all the same.
- Two paths of `std::net` have no test in the repository: a `bind` over several addresses that
  loses its grant (`each_bind`; a harness outside the repository checked it), and `BUSY` from
  `listen` after the port is bound, which gives `ResourceBusy`. The `std` overlay has no host tests
  at all. Give it a way to have them.
- `netcheck` waits up to 90 s for `net0`'s lease (`LEASE_NS`), longer than the 60 s of silence after
  which xtask gives up on a boot (`QUIET`). If the lease never comes, the boot can end without
  `netcheck`'s reason. `stdnet` keeps its limits below 60 s.
- `tools::sockets` (`user-std/tools/src/sockets.rs`) holds two unrelated things: the words and
  addresses that `nc` and `fetch` use, and the connection to `netd` that `net`, `ifconfig` and
  `ping` use (`net`, `CALL_NS`). Move the second beside those tools. `xtask/src/net_tools.rs` reads
  this file's text for the words it expects.
- No check ends `netd` under a program that uses `std::net`. The kinds of error it gives then are
  tested on the host, in `sumi-net` only.
- **Left out of phase 11 on purpose, with no phase yet** (spec §2; the owner asked for the list on
  22 December 2026). TLS is phase 12 and C sockets are phase 13, so they are not repeated here.
  - *Waiting on many sockets at once.* Async libraries such as `mio` and `tokio` need it. A program
    uses a thread for each connection until then.
  - *IPv6.* The phase decided on IPv4 first. `std::net` answers `Unsupported`.
  - *Multicast*, which finding devices on the local network needs. Broadcast and
    `set_linger(Some(_))` are `Unsupported` in `std::net` too.
  - *`vmnet` in QEMU*, so that other machines can reach Sumi there. It needs special rights on the
    Mac. Look at it again with `sshd` or Sumi's own website.
- `TcpStream::ttl()` of an accepted connection can be wrong if `set_ttl` on the listener came while
  an earlier `accept` was still waiting at `netd`.

## Minor review findings

Settled in milestone 1's fix wave:
- Spec §5.3: the `NoMemory` backoff timer stops once the event is queued; any write failure
  but `ShouldWait` and `NoMemory` ends the socket.
- Spec §5.5: `dnsd`'s outstanding queries stay below its per-app socket cap; the paragraph's
  lines reflowed.
- Plan: Task 1 says a `u8` count; milestone 2's host tests name the UDP peer set's eviction.
- `netdev_lists_are_bounded` checks 0 and 65 entries on all four list messages, both ways.
- `Nic::complete` no longer pretends to count a head the split queue never hands back.
- `serve::request` sheds a message with `txid` 0 (an event's shape), releasing its handles.
- Docs: `Received` may carry frames up to the slot less the header; `Nic::closed` returns true
  for other connections and wants the outbox cleared first; `Nic::delivered`'s wording;
  `Outbox::flush`'s bound under other errors.

- The driver (`virtio-net`): the link is read again after a client's reset, so the next
  `GetInfo` is current; `queue_pages` unmaps and unpins on a failed pin; the docs say how
  `STOP` is bounded (`devd`'s kill after 1 s) and that a stalled client costs a wake-up every
  10 ms; `serve::request`'s `None` sheds a message and keeps the connection (doc fixed).
- `netraw`'s doc says the driver answers a pool only `OK` or `INVALID`; its `BUSY` retry is
  kept as a guard.

Left as they are:
- `attach_pool` does not call `Pool::new`: `Pool::new` takes the object and drops it on a
  refusal, while `attach_pool` must hand a refused object back to be unpinned and closed.
- `client_close_resets_before_unpin` records the release after `closed` returns: the release
  list is borrowed by `closed` itself, so the reset closure cannot look at it.
  `failed_reset_keeps_the_pool` pins the order instead (a failed reset releases nothing).
- `SplitQueue::take_used` takes at most a queue's worth of entries per call, by design (NET2);
  a good entry behind junk waits for the next interrupt.
- The driver reads the link (about ten register reads) on every interrupt, because the
  configuration change shares the MSI-X vector and there is no ISR to read. Reading it only
  when `config_generation` moves would be cheaper under TCG; worth doing if `netd`'s
  throughput checks show it.
- On x86 a driver slower than 10 s to bind makes `netraw` say "no network card" instead of
  `FAILED:`; the boot still fails, on the missing ARP lines.
