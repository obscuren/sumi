---
title: Change Sumi networking without widening who can reach what
description: Trace a networking change to its owner, keep the network invariants and prove it.
audience: contributing
subsystem: networking
topic: networking-changes
status: current
verified_at: "72c06d98600b8e70e88f9f47e1fe89d4dc8943d1"
order: 10
sources:
  - user/virtio-net/src/main.rs
  - crates/sumi-netdev/src/
  - user-std/netd/src/
  - user-std/dnsd/src/
  - crates/sumi-net/src/
  - third_party/rust-std-sumi/
  - crates/sumi-proto/src/net.rs
  - crates/sumi-proto/src/netdev.rs
  - crates/sumi-proto/src/dns.rs
  - crates/sumi-proto/src/tests.rs
  - user-std/privd/src/lib.rs
  - user-std/privd/src/program.rs
  - user-std/privd/src/tests.rs
  - crates/sumi-policy/src/
  - crates/sumi-config/src/lib.rs
  - crates/sumi-config/src/tests.rs
  - crates/sumi-supervise/src/net_listen.rs
  - user/sumi-rt/src/supervise.rs
  - user/conf/policy.conf
  - user/conf/services-system.conf
  - user/testconf/login-system.conf
  - user/testconf/policy.conf
  - user/testprogs/src/bin/netcheck.rs
  - user/testprogs/src/bin/dnscheck.rs
  - user/testprogs/src/bin/dnsfake.rs
  - user/testprogs/src/bin/httpfake.rs
  - user/testprogs/src/bin/ncpeer.rs
  - user-std/stdnet/src/main.rs
  - user-std/sumi-tls/
  - user-std/sumi-http/
  - user-std/tlsfake/
  - user-std/llmfake/
  - third_party/ring/SUMI.md
  - third_party/mozilla-certs/SUMI.md
  - crates/sumi-kurafs-serve/src/certs.rs
  - user-std/tools/src/net/
  - user-std/tools/src/specs.rs
  - fude/src/narrow.rs
  - xtask/src/net_tools.rs
  - xtask/src/net.rs
  - xtask/src/main.rs
  - xtask/src/std_toolchain.rs
  - xtask/src/user.rs
---

# Change Sumi networking without widening who can reach what

Suppose you change how `netd` decides whether a `Bind` outside loopback
may go ahead. A mistake here does not crash anything. It quietly lets a
program that holds no listen grant, or holds another app's grant, accept
connections from the wire. Start from the host test that pins today's
decision, then follow the decision through every component that carries
it.

A *listen grant* is a channel that `netd` serves. A `Bind` that shows its
client end may listen on one protocol and port outside 127/8. A *configure
grant* lets its holder change one interface's settings, renew its lease and
save the settings. `/admin/net` is the node that mints both.

## Reproduce the current decision

From the repository root, with the pinned toolchain and cached
dependencies, run the test that checks how `netd` recognises a grant.

```sh
cargo test --locked --offline --manifest-path user-std/Cargo.toml -p netd --lib \
    tests::listen_grant_is_recognised_by_its_peer_and_app -- --exact
```

Look for exactly one passing test. In the
[test](../../../user-std/netd/src/tests.rs), `ListenGrants` records a
served grant whose server end has id 40, for app 7. The client end, with
peer 40, counts as that grant only on a socket of app 7. The test also
checks that each of the following counts as no grant:

- the same end on another app's socket;
- `netd`'s own end;
- another channel;
- a stream end with the same peer;
- an end with no peer;
- a handle the kernel refused;
- any end once the grant is gone.

The neighbouring test `bind_needs_a_grant_outside_loopback` checks the
other half of the rule. Loopback binds are free. A UDP bind on port 0 is a
client's bind and needs no grant. Every other bind on 0.0.0.0 or on
`net0`'s address needs a matching grant, so a TCP bind there on port 0 is
always refused: no grant names port 0.

## Find the owning component

Each part below owns one boundary. Change the part that owns the behavior,
then check the parts that call it.

- **`virtio-net`** moves frames between the card and `/dev/net0`. Start in
  the [driver](../../../user/virtio-net/src/main.rs) and
  [`sumi-netdev`](../../../crates/sumi-netdev/src/lib.rs).
- **`netd`** owns the stack, sockets, grants and `/etc/net.conf`. Start in
  [`user-std/netd/src/`](../../../user-std/netd/src/).
- **`dnsd`** turns names into IPv4 addresses on `/svc/dns`. Start in
  [`user-std/dnsd/src/`](../../../user-std/dnsd/src/).
- **`sumi-net`** is the client side of both services. Start in
  [`crates/sumi-net/src/`](../../../crates/sumi-net/src/).
- **`std::net`** is a thin layer over `sumi-net`, in
  [`net.rs`](../../../third_party/rust-std-sumi/files/std/src/sys/pal/sumi/net.rs)
  of the `std` overlay. It owns timeouts, non-blocking calls and the texts of
  errors. `with_listen_grants` in
  [`startup.rs`](../../../third_party/rust-std-sumi/files/std/src/sys/pal/sumi/startup.rs)
  finds a program's grants. See [Change the std backend](#change-the-std-backend).
- **`sumi-tls`** decides whom a program trusts for `https`, in
  [`user-std/sumi-tls/src/`](../../../user-std/sumi-tls/src/). See
  [Change whom programs trust](#change-whom-programs-trust).
- **Wire formats** define messages, bounds and ordinals:
  [`net.rs`](../../../crates/sumi-proto/src/net.rs),
  [`netdev.rs`](../../../crates/sumi-proto/src/netdev.rs) and
  [`dns.rs`](../../../crates/sumi-proto/src/dns.rs).
- **`privd`** decides `net.listen`, `net.configure` and `net.sockets`.
  `net_grant` in [`lib.rs`](../../../user-std/privd/src/lib.rs) and `grant_net`
  in [`program.rs`](../../../user-std/privd/src/program.rs) make the first two.
  `net.sockets` is a snapshot of every app's sockets, not a grant.
- **The network tools** ask `privd` where they need a grant. `net`, `ifconfig`,
  `ping` and `host` speak through `sumi-net`, `nc` and `fetch` through
  `std::net`. Their logic is in
  [`user-std/tools/src/`](../../../user-std/tools/src/), as library
  modules with host tests, and the programs in `src/bin/` only connect it.
  `fetch`'s HTTP is a library of its own, in
  [`user-std/sumi-http/src/`](../../../user-std/sumi-http/src/).
  Options and help come from [`specs.rs`](../../../user-std/tools/src/specs.rs).
- **Fude's `only net`** decides which services and certificate folders a narrowed
  program keeps, in
  [`narrow.rs`](../../../fude/src/narrow.rs) (invariant N2). It must never add
  `/svc/privilege`.
- **`sumi-policy`** parses policy lines and keeps remembered approvals.
  Start in [`crates/sumi-policy/src/`](../../../crates/sumi-policy/src/).
- **`sumi-config`** decides who keeps `/dev/net0` and `/admin/net`, and
  checks the `net_listen` key, in
  [`lib.rs`](../../../crates/sumi-config/src/lib.rs).
- **`init`** asks `netd` for the grants of services with `net_listen`:
  [`net_listen.rs`](../../../crates/sumi-supervise/src/net_listen.rs) holds
  the steps and `ask_grants` in
  [`supervise.rs`](../../../user/sumi-rt/src/supervise.rs) makes the calls.
- **Shipped configuration** starts the services and sets the policy:
  [`services-system.conf`](../../../user/conf/services-system.conf) and
  [`policy.conf`](../../../user/conf/policy.conf). The login test
  configuration has its own
  [`login-system.conf`](../../../user/testconf/login-system.conf) and
  [`policy.conf`](../../../user/testconf/policy.conf).

For the `Bind` example the decision is `may_bind` and `ListenGrants` in
[`access.rs`](../../../user-std/netd/src/access.rs). `Table::bind` in
[`sockets.rs`](../../../user-std/netd/src/sockets.rs) applies it.
`serve_grants` in [`program.rs`](../../../user-std/netd/src/program.rs)
reads each grant's server-end id with `handle_info` as the grant is served.
On the client side, `TcpListener::bind` and `UdpSocket::bind` in
[`socket.rs`](../../../crates/sumi-net/src/socket.rs) hand the grant over
and take it back from the reply. `std::net` calls them. Its plain `bind` first
asks without a grant, and only when refused shows the program's start grants one
at a time. Its `bind_with_grant` shows the one it is given.

A grant can reach a program in two ways.
`privd` asks `netd` for one after the policy and the admin box approve
`net.listen`. `init` asks for one per `net_listen` item before a service
starts. Check both paths.

## Keep the contracts

The network invariants, NET1 onwards, are in
[section 18](../../invariants.md#18-network-phase-11). Each entry names
its implementation symbols and the tests that check it. Read the entries
for the parts you touch before you change them.

- **NET1.** Only `netd`'s view keeps `/dev/net0`.
- **NET2 and NET3.** The card is untrusted input to its driver, and a
  frame slot has one owner at a time.
- **NET4.** Nothing outside the machine reaches a listener without a grant.
- **NET5.** `netd` decides by the connection a request arrives on, never
  by uid.
- **NET6.** No client can stall `netd` or take more than its app's share.
- **NET7.** A driver restart keeps TCP connections. A `netd` restart
  resets every socket.
- **NET8.** No socket carries a raw frame or a raw IP packet.
- **NET9.** `dnsd` accepts only replies that match its query, and a
  malformed reply never panics it.
- **NET10.** Traffic to the machine's own address never leaves the machine.
- **NET11.** A next hop that does not answer holds up only what is sent to
  it. smoltcp must never have a neighbour to ask for:
  [`onehop.rs`](../../../user-std/netd/src/onehop.rs) keeps it so, and
  [`neigh.rs`](../../../user-std/netd/src/neigh.rs) bounds what waits.
- **NET12.** A program makes no TLS connection before it has read whom an admin
  blocked, and whom it is to trust.
- **NET13.** A server is refused if a certificate it sends has a blocked key, or
  if only blocked authorities vouch for it.
- **NET14.** A session, and Fude's `only net`, give the certificate folders with
  the network.

Check the section for later entries. This list may be behind it.

Two invariants outside the network section carry part of the design.
[H9](../../invariants.md#1-handles-and-rights) makes `handle_info` the
kernel's answer to which channel a handle belongs to. NET4's grant
recognition depends on it. [D6](../../invariants.md#11-services-phase-6)
keeps driver restarts behind `/admin/devices` or a grant from it. That is
why the guest check restarts `virtio-net` through `privd`'s admin box and
not from a test program.

Approved decisions, including the owner's rulings R1 to R9, are in the
[networking design](../../superpowers/specs/2026-12-19-sumi-phase11-networking-design.md).
Check it before you change an authority rule or a wire format. If your
change would alter an invariant, raise it for architectural review first,
as the [documentation rules](../../AGENTS.md) require.

## Change the std backend

`std` for Sumi is a pinned nightly's library with Sumi's overlay in
[`third_party/rust-std-sumi/`](../../../third_party/rust-std-sumi/SUMI.md).
Invariant [T2](../../invariants.md#14-third-party-code) sets the rules:

- An overlay file never replaces an upstream file. Where upstream code must
  change, change the patch. For the network it is one arm in
  `sys/net/connection/mod.rs`, in
  [`0001-sumi-target.patch`](../../../third_party/rust-std-sumi/patches/0001-sumi-target.patch).
- `SUMI.md` lists every overlay file and patch, and describes how `std::net`
  behaves on Sumi. Update it with the code.
- `std` uses five Sumi crates, `sumi-net` among them (`CRATES` in
  [`std_toolchain.rs`](../../../xtask/src/std_toolchain.rs)). A change to the
  overlay or to one of them makes xtask build a new toolchain copy, and every
  `std` program is built again.

Put a decision where a host test can reach it. Which kind an error gets is
decided in [`error.rs`](../../../crates/sumi-net/src/error.rs) and checked by
`each_error_has_its_kind`. The backend itself has no host test. For a change
there:

1. Build the programs in `user-std` for both architectures.
2. Add a case to [`stdnet`](../../../user-std/stdnet/src/main.rs), in `CASES`,
   and its line to `STDNET` in [`main.rs`](../../../xtask/src/main.rs). The host
   test `stdnet_steps_match_the_program` compares the two.
3. Update [Use the network with std::net](../../developers/networking/std-net.md).

## Change whom programs trust

A mistake here lets a program accept a false site, and nobody sees it. Every
such change has the Full review tier.

- **The rules** for files, blocks and messages are in
  [`user-std/sumi-tls/src/`](../../../user-std/sumi-tls/src/): `pem.rs` reads a file,
  `trust.rs` the folders, `verify.rs` checks a server and `error.rs` has the words. A
  fault must refuse the connection, never be passed over (NET12). Break the rule you
  touch once, and see its test fail.
- **The tests** are in `src/tests/files.rs` and `src/tests/tls.rs`. They use their own
  folders, because a Mac has no `/etc/certs`. The second connects over loopback
  in TLS 1.3 and 1.2.
- **The test certificates** are in
  [`tests/certs/`](../../../user-std/sumi-tls/tests/certs/README), and `make.sh` there
  says what each is for. To add one, add it to the script and run it. It needs
  OpenSSL 3.4 or newer and no network, and replaces them all. The one private key
  is public. Never trust these certificates anywhere else.
- **Mozilla's list** is written by a program, never by hand. Its
  [notes](../../../third_party/mozilla-certs/SUMI.md) say how to update it and check it.
- **`ring`**, the cryptography, is a copy with three changed lines. Its
  [notes](../../../third_party/ring/SUMI.md) say how to take a new version (invariant
  [T11](../../invariants.md#14-third-party-code)). Its C code is compiled with the
  settings of `c_compiler` in [`std_toolchain.rs`](../../../xtask/src/std_toolchain.rs).
- **The folders** in `/etc/certs` are made by `kurafsd`, in
  [`certs.rs`](../../../crates/sumi-kurafs-serve/src/certs.rs).
- **A new message** also goes into
  [Network commands](../../reference/networking/network-commands.md#fetch) and, if a
  person can do something about it, into the pages for users and administrators.

## Add the regression test

Write the failing case first, beside the test that already covers the
rule. For the `Bind` example, add a row to
`listen_grant_is_recognised_by_its_peer_and_app` or
`bind_needs_a_grant_outside_loopback`. Run it red against the old decision
before you change `access.rs`. Most `netd` and `dnsd` decisions are
library code that takes a fake device and an explicit time, so a host test can
reach them without a guest.

Run the host tests of every part you touched. Each of these commands
exists and passes at this page's revision.

```sh
# netd, dnsd and privd (separate workspace under user-std/)
cargo test --locked --offline --manifest-path user-std/Cargo.toml -p netd --lib
cargo test --locked --offline --manifest-path user-std/Cargo.toml -p dnsd --lib
cargo test --locked --offline --manifest-path user-std/Cargo.toml -p privd --lib

# the network tools, their help and their end-to-end tests
cargo test --locked --offline --manifest-path user-std/Cargo.toml -p tools
cargo test --locked --offline --manifest-path user-std/Cargo.toml -p sumi-http

# whom programs trust, Mozilla's list, and the https server of the guest checks
cargo test --locked --offline --manifest-path user-std/Cargo.toml -p sumi-tls
cargo test --locked --offline --manifest-path user-std/Cargo.toml -p tlsfake

# the model service, and its worker against the language model of the guest checks
cargo test --locked --offline --manifest-path user-std/Cargo.toml -p llmd
cargo test --locked --offline --manifest-path user-std/Cargo.toml -p llmfake

# the certificate folders, and what Fude's `only net` keeps
cargo test --locked --offline -p sumi-kurafs-serve --lib certs
cargo test --locked --offline --manifest-path fude/Cargo.toml --test narrow

# client crate, wire formats, driver core, policy, init's grant steps
cargo test --locked --offline -p sumi-net --lib
cargo test --locked --offline -p sumi-proto --lib
cargo test --locked --offline -p sumi-netdev --lib
cargo test --locked --offline -p sumi-virtio --lib
cargo test --locked --offline -p sumi-policy --lib
cargo test --locked --offline -p sumi-supervise --lib

# configuration rules (NET1, NET4's net_listen and /admin/net)
cargo test --locked --offline -p sumi-config --lib net

# the guest checks' expected lines, pinned against the programs
cargo test --locked --offline -p xtask --lib -- \
    netcheck dnscheck stdnet net_tools net_args_by_profile only_the_login_images_seed
```

The `sumi-config` filter `net` selects that crate's networking tests. If
tests unrelated to networking fail in a crate
you run whole, run them on the base revision before you blame your change.

A wire format change in `sumi-proto` also needs encode, decode and bounds
cases. Use `net_round_trips`, `net_bounds_are_enforced`,
`net_ordinals_are_unique` and the `netdev_*` tests in
[`tests.rs`](../../../crates/sumi-proto/src/tests.rs). A `dns.rs` change
also needs that module's own tests.

Do not run `cargo test --workspace`. If another session is using
`cargo xtask`, run only host tests until it finishes.

## Run the guest checks

Host tests cannot reach `init`'s grant calls, or `netd` reading a real
grant's server-end id with `handle_info`. They also cannot run a whole
driver restart under a live TCP connection. NET4, NET5 and NET7 each say
which parts only the guest covers. Before you run anything, follow the
[guest network checks](../../engineering/networking/guest-network-checks.md):
they need the owner's go and the shared QEMU lock.

- **`netraw`** runs in the services boot. It covers NET1's test exception,
  NET3's reopen and a driver restart under a raw client.
- **`netcheck`** runs in the login boot. It covers the lease, ping,
  loopback TCP, the host echo, NET4's refusal and grant, and NET7's driver
  restart under a transfer, on x86 and on aarch64.
- **`dnsfake` and `dnscheck`** run in the login boot. They cover
  `localhost`, `/etc/hosts`, an answer, a name error and a dropped
  wrong-id reply (NET9).
- **`stdnet`** runs in the login boot, twice. It covers `std::net`: TCP and UDP
  over loopback, a bind refused and one granted (NET4), names, and a program
  without `/svc/net`.
- **The network tools** run in the login boot, typed into a session, with
  every change behind the admin box, and in the `fude-net` boot, from Fude.
  Their steps are in [`net_tools.rs`](../../../xtask/src/net_tools.rs).
  `httpfake`, `ncpeer` and `tlsfake` are the other ends.
- **`tlsfake`** is an `https` server with the test certificates, on 127.0.0.1:8443
  to 8448. One port has a good certificate, four have a fault each, and one ends
  without TLS's own end. The login boot fetches from all six, and waits for the
  alert with which `fetch` tells `tlsfake` why it refused it. The `fude-net`
  boot fetches 8 MiB, then adds the test authority with `sudo tee`, blocks it, and
  tries again each time, also under `only net` (NET12 to NET14). `tlsfake` and
  the test authority are in the login image and in the Doom boot's, which is made
  from it. No image for users has them.
- **`llmfake`** is a language model with set answers, on 127.0.0.1:8081, in the same images. The
  `fude-net` boot asks it through `llmd` with `ask`: whole and broken answers, a refused
  certificate, **Ctrl+C**, and a question that is refused before it is read. Then it checks the
  list with a reason, two answers at once and a refused third. The program `asktest` stops an
  answer and asks at a place that has changed. The [recorded
  runs](../../engineering/networking/guest-network-checks.md#assistant-round-1-24-december-2026) say
  where they passed.

A regression shows up in one of the following ways:

- a line `netcheck: FAIL <step>: <reason>`, `dnscheck: FAIL <step>: <reason>`
  or `stdnet: FAIL <case>: <reason>`;
- `init` logging that `netcheck`, `dnscheck`, `dnsfake`, `httpfake`, `ncpeer`,
  `tlsfake`, `llmfake`, `stdnet`, `stdnet-nonet` or `dnsd` crashed;
- a line `httpfake: FAIL …`, `ncpeer: FAIL …`, `tlsfake: FAIL …` or `llmfake: FAIL …`;
- an expected line that never arrives before the boot's timeout.

xtask then reports `xtask: login boot failed:` with the matched line or
the step that timed out. For example, a change that let a grantless bind
through would end `netcheck` with
`netcheck: FAIL bind 0.0.0.0:7071: bound without a grant`. A change that
broke the grant path would end it with a line starting
`netcheck: FAIL listen 0.0.0.0:7070:`. A `dnsd` that took the forged reply
would end `dnscheck` with a line starting `dnscheck: FAIL spoofed.test:`,
because the forged address is 10.0.2.66 and the check expects 10.0.2.78.

If you change a line a guest program prints, update the expected steps in
[`xtask/src/main.rs`](../../../xtask/src/main.rs) in the same change. The steps
for the network tools are in
[`net_tools.rs`](../../../xtask/src/net_tools.rs). The xtask tests above compare
them with the programs.

A new network tool also needs its entry in `specs.rs`, a place in the system
image, and its lines in [Network commands](../../reference/networking/network-commands.md).

## Choose the review tier

Pick the tier from the actual diff, as the
[repository workflow](../../../AGENTS.md) says.

- **Full.** Anything in `sumi-proto`, `privd`, `sumi-policy`, listen or
  configure grants, `/admin/net` or who keeps `/dev/net0`. Also `init`'s
  grant plumbing, `std`'s search for a grant and service start order. Also whom
  programs trust: `sumi-tls`, `ring`, Mozilla's list and the certificate folders. Any merge
  commit or commit to
  `main` is Full as well. Most networking changes land here, because the
  subsystem is a permission boundary.
- **Standard.** Changes that touch none of those areas, for example a
  `netd` log line, a refactor inside `dnsd`'s cache that changes no
  behavior, or a test-only change.
- **When in doubt, choose Full.** A reviewer who finds the diff belongs in
  a higher tier blocks it.

Record the commands, the target, the results and anything you skipped. Then
assess which networking pages your change affects. The
[subsystem page](../../subsystems/networking/README.md) lists the existing
pages for each audience.
