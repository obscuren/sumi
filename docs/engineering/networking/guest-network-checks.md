---
title: Run the guest network checks and read their verdict
description: Boot the services, login and fude-net images under QEMU user-mode networking and judge each line.
audience: engineering
subsystem: networking
topic: guest-network-checks
status: current
verified_at: "6c5852337340d6c2672585e664e4750476802dd0"
order: 10
sources:
  - xtask/src/net.rs
  - xtask/src/net_tools.rs
  - xtask/src/arm_boot.rs
  - xtask/src/qemu.rs
  - xtask/src/main.rs
  - xtask/src/image.rs
  - xtask/src/image/desktop.rs
  - xtask/src/desktop/login.rs
  - user/testprogs/src/bin/netcheck.rs
  - user/testprogs/src/bin/dnscheck.rs
  - user/testprogs/src/bin/dnsfake.rs
  - user/testprogs/src/bin/netraw.rs
  - user/testprogs/src/bin/httpfake.rs
  - user/testprogs/src/bin/ncpeer.rs
  - user-std/stdnet/src/main.rs
  - user-std/tlsfake/src/
  - user-std/llmfake/src/
  - user/testprogs/scripts/
  - user/testconf/login-system.conf
  - user/testconf/models.toml
  - user/testconf/desktop-clients.conf
  - user/testconf/policy.conf
  - user/testconf/services.conf
---

# Run the guest network checks and read their verdict

Does a networking change still work in a booted guest, through a real
virtio-net card, `netd`, `dnsd`, the network tools and a driver restart? Host
tests cannot show that. This page shows how to run the guest checks so that another
engineer can repeat them. It also says, before you run anything, which
lines count as a pass and which as a failure.

## What runs where

The checks live in three test boots, and one line of a fourth. All are part of
`cargo xtask test --boots`, and all run on x86 and on aarch64 with the same
steps.

- **The services boot** runs `netraw`, which holds `/dev/net0` itself.
  This is NET1's test exception: a configuration without `netd`. It
  checks that QEMU's router answers ARP three times: on the first connection,
  after the driver reset the card for a new client, and after
  `devd` restarted the driver.
- **The login boot** runs `netd`, `dnsd` and nine test services from
  [`login-system.conf`](../../../user/testconf/login-system.conf):
  - `netcheck` has a listen grant for TCP 7070 (`net_listen = tcp:7070`);
  - `dnsfake` is a fake DNS server on UDP 127.0.0.1:53;
  - `dnscheck` asks `dnsd` for names through `sumi_net::resolve`;
  - `httpfake` is a web server on 127.0.0.1:80;
  - `ncpeer` is the other side of `nc`, on 127.0.0.1:7000 and 7010 to 7012;
  - `tlsfake` is an `https` server on 127.0.0.1:8443 to 8448, with test certificates
    (since phase 12 part B);
  - `llmfake` is a language model with set answers, on 127.0.0.1:8081. `llmd` asks it for the
    command `ask`. Of the boots that have it, only `fude-net` types `ask`;
  - `stdnet` uses the network through Rust's `std::net`. It has a listen grant for
    TCP 7072 (`net_listen = tcp:7072`);
  - `stdnet-nonet` is the same program with the argument `nonet` and no
    `/svc/net` in its view.

  It then types the network tools into a session, as a person would:
  `net`, `ifconfig`, `ping`, `host`, `fetch` and `nc`, and the changes `net
  down`, `up`, `save`, `renew`, `static` and `dhcp`, each through the admin
  box ([`net_tools.rs`](../../../xtask/src/net_tools.rs), `login_steps`).

  The login boot's disk gets `/etc/net.conf` with
  `net0 = dhcp dns 127.0.0.1` and `/etc/hosts` with `10.0.2.100 echo.test`
  and `10.0.2.101 web.test`. It also gets `/etc/models.toml`, a copy of
  [`models.toml`](../../../user/testconf/models.toml), with `llmfake` as the default model.
  All three files are written only into new disks of the login images
  (`login_etc_files` in [`image.rs`](../../../xtask/src/image.rs)).

- **The `fude-net` boot** uses the login image and types into Fude, over
  loopback only (`FUDE` in the same file). It checks what `fetch` leaves of
  existing files, 160 KiB through `fetch` and `nc`, a listen grant cancelled
  and granted, **Ctrl+C** on `ping` and on `fetch`, and `only net` with
  `reach`. Since phase 12 part B it also has steps for 8 MiB over `https` and for an
  authority that is added and then blocked. Its last steps are for [`ask` and
  `llmd`](#the-cases-of-ask).
- **The `graphical` boot** runs `ping` and `host` in a Suzuri window, whose session is
  one of its own (D7j in the
  [invariants](../../invariants.md#11-services-phase-6)). It runs `ask` there too, which must say that
  there is no default model: `llmd` runs in this boot, and its disk has no `/etc/models.toml`.

Every boot of the login image starts the nine test services. Only the login
boot has the network forwards and checks every one's lines.

## Environment and controls

QEMU's user-mode network ("slirp") gives the guest a NAT router at
10.0.2.2, DHCP, a DNS forwarder at 10.0.2.3 and the address 10.0.2.15. It
needs no root and no host setup. The card is a modern virtio-net device at
PCI 00:07.0 with no boot ROM. QEMU gives it the address
52:54:00:12:34:56. [`net.rs`](../../../xtask/src/net.rs) defines three
profiles.

| Profile | `-netdev` value | Used by |
| --- | --- | --- |
| Check | `user,id=net0,restrict=on` | Automated boots, kernel tests on ARM and SDK sessions |
| Forwarded | Check plus `hostfwd` and `guestfwd` | The login boot |
| Run | `user,id=net0` | `cargo xtask run` and `desktop`, with outgoing access |

With `restrict=on` the guest reaches only QEMU's own router and the
forwards that a test sets. No check depends on the internet. In the
Forwarded profile:

- `guestfwd` makes 10.0.2.100:7 a host echo server, which xtask starts on
  a port the host chooses;
- a second `guestfwd` makes 10.0.2.101:80 a host web server, for `fetch`;
- `hostfwd` brings a free port on the host's 127.0.0.1, from 20000 to
  29999, to the guest's port 7070.

If QEMU exits before the guest prints a line, the forwarded port was
probably taken. xtask then tries another port, three tries in all.

With `restrict=on`, QEMU's DHCP names no gateway. A guest in the Check or
Forwarded profile therefore reaches 10.0.2.0/24 only.

Both machines have the card at the same place. Two ARM launches have none
(`-nic none`): `cargo xtask boot-check`, whose boot module has no driver for
it, and the HVF probe, whose guest never runs. No boot that runs `netd` lacks
a card, so the no-card path of `netd` and `dnsd` is tested on the host only.

Each test boot gets its own directory with an ESP, firmware variables and
a fresh Kura disk: `target/sumi/boots/<boot>/` on x86 and
`target/arm-boots/<boot>/` on aarch64. These disks are disposable and use
the test accounts of the test configuration. The run touches no personal
pool or run disk.

xtask takes QEMU from `third_party-fetched/qemu/bin/` in the worktree or
in the primary checkout, and otherwise from `PATH`.

## Decide the verdict before running

A boot passes when xtask prints `xtask: <boot> boot passed`. It fails, with
the reason, as `xtask: <boot> boot failed: <reason>`. The reason is one of
the following:

- a matched fail line, shown as `line matched (<tag>, <text>): <line>`;
- a step that never came, shown as `step <n> not within <s>s` or as
  `timed out after <s>s`;
- QEMU exiting.

The login boot may take at most 300 s.

The guest programs print one line per step that passes, in the order
below. xtask matches the lines in that order (`NETCHECK`, `DNSCHECK`,
`NETCHECK_RESTART`, `STDNET` and `STDNET_OVER` in
[`main.rs`](../../../xtask/src/main.rs), and the tools'
steps in [`net_tools.rs`](../../../xtask/src/net_tools.rs)).

The boots must print these lines, on both architectures:

1. **`netraw`** (services boot): `arp 10.0.2.2 is at`, then
   `arp after reopen: 10.0.2.2 is at`, then
   `arp after restart: 10.0.2.2 is at`.
2. **`netd`** (login boot): `netd: net0 lease 10.0.2.15/24`.
3. **`netcheck`** (login boot): `ping 10.0.2.2 ok`, `loopback tcp ok`,
   `echo through 10.0.2.100:7 ok`, `bind 0.0.0.0:7071 refused`,
   `listen 0.0.0.0:7070 with grant ok`, `echoed 30 bytes for the host`,
   `transfer started`. The restart steps below add the last two lines.
4. **`dnsd` and `dnsfake`** (login boot): `dnsd: serving /svc/dns` and
   `dnsfake: ready`.
5. **`dnscheck`** (login boot): `localhost 127.0.0.1 ok`,
   `echo.test 10.0.2.100 ok`, `fake.test 10.0.2.77 ok`,
   `nx.test not found ok`, `spoofed.test 10.0.2.78 ok`, `done`.
6. **`stdnet`** (login boot): one line `<case> ok` for each case in the
   [table below](#the-cases-of-stdnet), in that order, then `done`. Beside it,
   `stdnet-nonet` logs `no_network ok`. Its lines start with `stdnet: ` too, but
   carry the tag `stdnet-nonet`.
7. **The network tools** (login boot): `checker` prints each line with the
   program's name, then how it ended, for example
   `ping  2 packets transmitted, 2 packets received, 0.0% packet loss` and
   `ping ended (exit code: 0)`. For a change, `privd` must log
   `net.configure net0 for test: granted (password)`, and `netd` what it did,
   such as `netd: net0 renewing its DHCP lease`.

   One step checks that a silent address holds up nobody (NET11). It takes
   about 11 s. `ping -c 10 -W 1000 10.0.2.99` must end with
   `10 packets transmitted, 0 packets received, 100.0% packet loss` and
   `ping ended (exit code: 2)`. While it runs, any line starting
   `ping: sendto: ` fails the boot: ten requests are more than an echo socket
   holds, so one that waited in it would make a later one `BUSY`. Then
   `fetch -o - http://web.test/hello` must print `sumi fetch ok`. That is the
   first packet to 10.0.2.101.

   `fetch` must refuse a server of `tlsfake` five times, and each time tell it why.
   So the boot also waits for the server's line, which may come before or after
   `fetch`'s own: `tlsfake: PORT: no request: received fatal alert: NAME`.

   | Port | Fault | `NAME` |
   | --- | --- | --- |
   | 8444 | The certificate is for another name | `BadCertificate` |
   | 8445 | An unknown authority | `UnknownCA` |
   | 8446 | The certificate expired | `CertificateExpired` |
   | 8447 | The certificate is not valid yet | `CertificateExpired` |
   | 8443, without `--ca-cert` | An unknown authority | `UnknownCA` |

   `unexpected end of file` in place of the alert means that `fetch` closed the
   connection without giving its reason.
8. **The network tools** (`fude-net` boot): the lines of the files `n01.out`
   to `n69.out` in `/tmp`, in the order of `FUDE`. `tlsfake` logs an alert here too,
   `CertificateUnknown` for a blocked authority, but the boot does not wait for it.
   The files from `n41.out` on are of [`ask`, and of the programs beside
   it](#the-cases-of-ask).

Each `netcheck`, `dnscheck` and `stdnet` line starts with the program's name and a
colon, for example `netcheck: ping 10.0.2.2 ok`. The lists leave the
prefix out.

The host side of `netcheck`'s listen step must also succeed. xtask
connects through `hostfwd`, sends the 30-byte payload
`netcheck: hello from the host` and a newline, and expects exactly those
bytes back. Otherwise the login boot fails with
`netcheck: no echo through hostfwd: <reason>`.

These lines fail the login boot:

- any line starting `netcheck: FAIL `, `dnscheck: FAIL `, `dnsfake: FAIL `,
  `httpfake: FAIL `, `ncpeer: FAIL `, `tlsfake: FAIL `, `llmfake: FAIL ` or `stdnet: FAIL `;
- `init` logging that `netcheck`, `dnscheck`, `dnsfake`, `httpfake`, `ncpeer`,
  `tlsfake`, `llmfake`, `stdnet`, `stdnet-nonet` or `dnsd` crashed;
- `netcheck: no network card` and `dnscheck: no DNS server`. These mean an
  undetected card, not a slow one;
- `clockd: the date is not known` and `clockd: cannot set the clock`, or `init`
  logging that `clockd` crashed.

`clockd`'s lines and those of `httpfake`, `ncpeer`, `tlsfake` and `llmfake` fail `fude-net` too.
In `fude-net`, so does a line of `llmd` with words of a question or an answer (`fake model`,
`log line`, `twee`) or with a server's (`Payload Too Large`), and one of `tlsfake` that starts `tlsfake: 8445 /`: a question sent to a server
whose certificate was refused. From `n62.out` on, so does `llmfake: answered another question`: a
question that reached the server although its model had moved.
A tool that prints something else than expected fails its step after 60 s, and its
real lines are among the last ones shown.

A failing step names itself, as in `netcheck: FAIL <step>: <reason>`. The
step names are `lease`, `ping`, `loopback tcp`,
`echo through 10.0.2.100:7`, `bind 0.0.0.0:7071`, `listen 0.0.0.0:7070`,
`host echo` and `driver restart mid-transfer` for `netcheck`. For
`dnscheck` they are the name looked up.

## The cases of stdnet

`stdnet` checks that a program on `std::net` gets what
[Use the network with std::net](../../developers/networking/std-net.md)
promises. Its source is
[`user-std/stdnet/src/main.rs`](../../../user-std/stdnet/src/main.rs).

| Case | What must hold |
| --- | --- |
| `tcp_loopback` | 64 KiB each way, the addresses each side sees, and the end of input |
| `try_clone_both_ways` | One thread writes 256 KiB while another reads the clone |
| `write_vectored` | One call sends all of its buffers, 9000 bytes in five, two of them empty. No buffers give 0. `BrokenPipe` after `shutdown(Write)`. |
| `shutdown_ends_a_read` | `shutdown` ends the peer's input, and a `read` or `write` that waits in another thread |
| `read_timeout` | `TimedOut`, not too early, and the connection still works |
| `peek` | The bytes stay for the next `read` |
| `nonblocking_accept` | `WouldBlock`, and a loop that polls gets every connection |
| `options` | `nodelay`, `ttl` and timeouts as `std` reports them. Not what the packets carry. |
| `refused` | `ConnectionRefused` where nobody listens |
| `bind_refused` | `PermissionDenied` for TCP on 0.0.0.0:7073, and for UDP on 7072, whose grant is for TCP |
| `granted_bind` | A plain `bind` of 0.0.0.0:7072 finds the grant, a connection to 10.0.2.15 gets through, and the grant can be used again |
| `udp` | Datagrams both ways, with and without `connect` |
| `udp_two_threads` | 200 datagrams, sent by one thread and received by another |
| `lookup` | `localhost`, `echo.test`, and `NotFound` for `nx.test` |
| `ipv6_unsupported` | `Unsupported`, and a list goes on to its IPv4 address |
| `page` | A page from `httpfake` on 127.0.0.1:80 |
| `no_network` (`stdnet-nonet`) | `NetworkDown` without `/svc/net` |

**Limits.** A case may take 50 s. Most waits inside a case end after 10 s.
Three wait up to 25 s for something that may still be starting: `granted_bind`
for `net0`'s lease, `lookup` for `dnsd`'s server and `page` for `httpfake`. All
are below the 60 s of silence after which xtask gives up on a boot, so a case
that hangs still says why.

The first case that does not hold ends the program with
`stdnet: FAIL <case>: <reason>`. The login boot waits for both runs to end
before it types `devctl restart virtio-net` or `net down net0`, which would take
the network from under them.

No case restarts `netd`, so what a program on `std::net` sees then is checked
on the host only, and only in part. No case makes a `bind` lose its grant, or
`netd` run out of room at `listen`.

## The cases of ask

`fude-net` ends with questions to `llmfake`
([`user-std/llmfake/src/lib.rs`](../../../user-std/llmfake/src/lib.rs)). Up to `n57.out` and in
`n59.out` a file holds what `ask` printed, both outputs, and then its exit code. `n65.out`,
`n66.out`, `n67.out` and `n69.out` do too, and `n64.out` has standard output and the exit code.
`n47.out` and
`n50.out` have no exit code, because **Ctrl+C** ends `ask` there, and `n55.out`, `n56.out` and
`n62.out` have none, because their programs run in the background. `n58.out` and `n60.out` are of
`kill`, and `n63.out` has only the exit code of `sudo tee`. `n61.out` and `n62.out` are of
[`asktest`](../../../user-std/llmfake/src/bin/asktest.rs), a client for what `ask` cannot show.

Which host tests know these texts? Up to `n53.out` the host tests of `llmfake` run `llmd`'s worker, `ask` and the server
against each other and expect the same text, but not for `n45.out`, `n46.out` and `n49.out`. For
these three, only the boot shows what `ask` prints. For `n53.out` they have the answer and the server's lines, but not what `ask` prints. For
`n47.out` and `n50.out` they compare only the first text of the answer, without `ask`. From
`n54.out` on `ask_steps_say_what_the_programs_say` in `net_tools.rs` compares the steps with the
sources: all of `n54.out`, the messages in `n57.out`, `n61.out` and `n62.out`, and `llmfake`'s
lines. For `n64.out` and `n65.out` the host tests of `llmfake` expect the same answer, and for
`n67.out` the same three turns. The other texts of `n65.out` to `n69.out` are in
`user-std/tools/tests/ask.rs`, and nothing compares them with the steps.

| File | Question | What must hold |
| --- | --- | --- |
| `n41.out` | `hello` | The answer, whole |
| `n42.out` | `pieces` | `één, twee, drie`, although the server's writes cut letters in two |
| `n43.out` | `echo`, with a line piped in | The text that says who the model is, the rules, the piped line as `\| log line` between `From outside …:` and `End of this part ….`, and the words after `From the user …:` reached the server. `ask` prints `…` for the code in these lines. The first line of the file ends `, with 9 bytes of piped text`. |
| `n44.out` | `broken` | An answer that stops within an object is a failure: `the answer ended early` |
| `n45.out` | `hello` to `badcert`, port 8445 of `tlsfake` | The certificate is refused, `tlsfake` gets the alert `UnknownCA`, and no question |
| `n46.out` | `hello` to `plain` | Plain `http` is refused for 10.0.2.101 |
| `n47.out` | `endless`, then **Ctrl+C** | Within 10 s the server sees `llmd` leave, and `llmd` logs `cancelled` |
| `n48.out` | `hello` | An answer, and not that the service is busy |
| `n49.out` | `hello` under `only net` | `ask: there is no model service here` |
| `n50.out`, `n51.out` | `silent`, then **Ctrl+C**, then `hello` | The same as `n47.out` and `n48.out` when no more of the answer comes, so only a broken connection can end it. `llmfake` logs `left during the silence, asked 6 bytes`. In the line of `llmd` the question is longer, as `ask` sends a text of its own before it. |
| `n52.out` | 200 KiB, piped in from `fetch` | The server refuses it unread, and `ask` says so: `answered 413 Payload Too Large`. The first line of the file ends `, with 204800 bytes of piped text`. |
| `n53.out` | `hello` to `unnamed`, which has no `model` | The answer. `llmfake` logs `listed its model`: `llmd` asked it for the name. Then it logs `answered hello, with reasoning_effort low, temperature 0.8, top_p 0.95, top_k 20`: the settings of the entry arrived, and `0.80` in the file as `0.8` |
| `n54.out` | None: `ask -l` | The three usable models in the order of the file, then `plain: plain http is not allowed for this address` |
| `n55.out`, `n56.out` | `silent one` and `silent other`, both in the background | Both print `wait`, so two answers of one user are open at once |
| `n57.out` | `hello` | `ask: the model service is busy; try again in a moment`, and exit code 1 |
| `n58.out` | `kill` of the first | Within 10 s `llmd` logs `cancelled`, and `llmfake` logs `left during the silence, asked 10 bytes` |
| `n59.out` | `hello` | The answer, while the second silent one is still open |
| `n60.out` | `kill` of the second | As `n58.out`, with 12 bytes |
| `n64.out` | `slow`, whose answer begins after 4 s, with standard error on the terminal | `At last.` |
| `n65.out` | `slow`, both outputs in the file | The same. From `n64.out` on no file may have `ask: waiting`: it shows on a terminal only. |
| `n66.out` | `echo one` | The text that says who the model is, and `user: echo one` |
| `n67.out` | `echo two` with `-c` | The first line ends `, with 1 earlier question`, and the server got that text again, the first question, its answer and the new question |
| `n68.out` | None: `ls -l ask-*` and their number | One file, with the rights `-rw-------` |
| `n69.out` | `more` with `-c` and another `SUMI_TERMINAL_ID` | `ask: there is nothing to go on with in this terminal`, and exit code 1 |
| `n61.out` | `asktest stop`, then **Enter** twice | After the first **Enter** the answer ends: `cancelled`, 20 bytes, and `asktest: the question was stopped`. The second one ends the program, so what comes before it is not the end of a process. |
| `n62.out`, `n63.out` | `asktest place` in the background, then `sudo tee /etc/models.toml` with another place for `fake` | `asktest: the model may have changed or moved; nothing was sent`, and no question at `llmfake` |

`n62.out` comes last because it changes the list of the disk. A new step that reads the list has to
stand before it.

`llmd` frees the place of an answer in the same step in which it logs how the answer ended. The
boot waits for that line, at most 10 s, before it types the next question. So the line, and not the
next answer, shows that a place is not freed late: a user may have a second answer at a time, and
`n48.out` would come even if the first place were still taken.

The steps for `n64.out` to `n69.out` passed on x86_64 and aarch64 on 25 December 2026.

**Not covered in a guest:** a server that resets the connection. In `n52.out` `llmfake` leaves most
of the question unread, but `netd` sends no reset for that. How `ask: waiting` looks on a terminal,
also after **Ctrl+C**, `ask -c` in a window of Suzuri, and a second user who makes the name of the
file in `/tmp` first.

## The driver restart under a transfer (R1)

This step tests NET7's first half in the guest. A driver restart must keep
TCP connections. Owner ruling R1 of 21 December 2026 settled how the
restart is asked for. Invariant D6 keeps `/admin/devices` from every test
program, so the restart goes through `privd`'s admin box, as an
administrator would ask for it.

1. `netcheck` keeps the TCP connection to 10.0.2.100:7 that it opened at
   boot. Once it has read `net0`'s `driver_restarts` from `netd`'s status,
   it logs `netcheck: transfer started`. It then sends 1024 bytes at a
   time and checks every byte that comes back.
2. After `test logged in on 2 (session 1)`, xtask waits for
   `netcheck: transfer started` if it has not appeared yet. It then types
   `devctl restart virtio-net` in `test`'s shell on console 2.
3. The test policy line
   `devices.restart  group=admin  password=yes  remember=0` makes `privd`
   put the admin box on that screen. xtask waits for `dispd`'s
   `prompt on 2` and types the test account's password from the test
   configuration. The boot fails if the password appears in the log.
4. `privd` logs `devices.restart virtio-net for test: granted (password)`
   and `checker` logs `devctl  restarted virtio-net`.
5. `netcheck` polls the status every 500 ms. It waits until
   `driver_restarts` has grown, at most 240 s, and keeps checking bytes
   for 2 s more. Then it logs `netcheck: driver restart mid-transfer ok`
   and `netcheck: done`.

These steps are `NETCHECK_RESTART` in
[`main.rs`](../../../xtask/src/main.rs). The host test
`netcheck_restart_steps_follow_the_first_login` pins their place in the login
boot.

If no restart arrives within 240 s, the boot fails with
`netcheck: FAIL driver restart mid-transfer: no driver restart in time (…)`, the brackets
giving the last status and the number of rounds.
A connection that breaks during the restart fails it with the same step
name and a different reason.

## Take the QEMU lock

Get the owner's go before a guest run: the milestone plans require it.
Do not start one while another session is running `cargo xtask`.

xtask's own locks (`target/sumi/xtask.lock` and
`target/sumi/aarch64/xtask.lock`) live in each worktree's `target/`. They
keep two runs in one worktree apart, but not runs from two worktrees.
Sessions that share this machine therefore also take a directory lock in
the primary checkout's `.superpowers/`, which Git ignores. `mkdir` either
creates the directory or fails, so only one session can hold it.

```sh
# From the primary checkout (the one that holds main)
if mkdir .superpowers/qemu.lock; then
    printf 'session: %s\nworktree: %s\ncommand: %s\nstarted: %s\n' \
        "<session name>" "<worktree path>" "cargo xtask test --boots" \
        "$(date -u +%FT%TZ)" > .superpowers/qemu.lock/owner
else
    cat .superpowers/qemu.lock/owner
fi
```

If `mkdir` fails, read the owner file and wait. Do not remove a lock you
did not take.

## Run and record

From the worktree root, record the revision and tools, then run the boots
for each architecture. Keep the transcript.

```sh
set -o pipefail
mkdir -p target
log=$(mktemp target/net-guest.XXXXXX)
printf '%s\n' "$log"
{
    git rev-parse HEAD
    git status --short
    rustc -Vv
    cargo -V
    cargo xtask doctor --arch x86_64
    cargo xtask --arch x86_64 test --boots
    cargo xtask doctor --arch aarch64
    cargo xtask --arch aarch64 test --boots
} 2>&1 | tee "$log"
```

Name the architecture every time. Without `--arch`, `cargo xtask test --boots`
tests the host's own, which is aarch64 on an Apple silicon Mac.

`cargo xtask doctor` prints the host prerequisites it found, including
QEMU. `test --boots` runs every test boot, not just those above, with
three boots at a time by default. Each architecture took 14 to 19 minutes on
the Mac of the runs below. Use `--jobs <n>` or `SUMI_TEST_JOBS` to
change that, and record the value. With more than one job, a boot's serial
lines are printed together with its result.

The full run, `cargo xtask --arch x86_64 test` without `--boots`, adds the host
and kernel tests. x86 has no command for all its kernel tests alone. At
`cecb03fc`, three host tests prevented the command from reaching QEMU. Two were
`sumi-config`'s `consoles_fit_the_memory` and
`desktop_is_optional_and_only_windowd_keeps_registration`, both about the
desktop's memory budgets. The third is xtask's `no_uid_gates`, since KuraFS
stage 7. The command stopped with
`xtask: host tests failed, kernel tests skipped`. The full `test` on aarch64 stopped
the same way. `test --boots` runs no host tests. Use `cargo xtask test --all-arch`
for the complete suite on both architectures and its additional checks.

The earlier x86 milestone runs omitted those three tests. xtask has no option for that. It starts
Cargo through the `CARGO` environment variable, so for these runs the variable named
a small wrapper script outside the repository. The script added
`--skip tests::<name>` for each of them to the plain `cargo test` and passed
every other command on unchanged. All other host tests ran.

To check the services boot alone, run `cargo xtask services-boot`, adding
`--arch` for the machine. On ARM only,
`cargo xtask --arch aarch64 fude-boot fude-net` runs the tools' Fude boot alone.
No command runs the login boot alone.

## Observations on record

The runs are recorded in [the invariants](../../invariants.md#18-network-phase-11)
and in the [open items](../../superpowers/plans/2026-12-19-sumi-phase11-followups.md).
The milestone observations below were taken from the recorded runs.

### Assistant round 1, 24 December 2026

Both architectures ran `test --boots` with the code of `e751a628`, under QEMU on a Mac. On
aarch64 all 50 boots passed. On x86 49 passed and `desk-hd` failed
([below](#failures-you-can-expect-that-are-not-networkings)). This counts the names in the log,
those that end in `boot passed` and the eight that end in `boot check passed`.

- **`fude-net`** (x86 157.7 s, aarch64 166.9 s) passed on both, with `n41.out` to `n53.out`. After
  each **Ctrl+C** `llmfake` saw the client leave and `llmd` logged `cancelled`. `tlsfake` got the
  alert `UnknownCA` and no question. aarch64 also passed it alone.
- **Login boot** (x86 111.9 s, aarch64 111.8 s) passed on both. `net sockets -a` listed `llmfake`'s
  `127.0.0.1:8081`.
- **`graphical` and `graphical-hd`** passed on both. In the terminal window `ask hello` said that
  there is no default model. The desktop login alone passed too: on x86, on x86 at 1920x1200, and
  on aarch64.
- **Without `llmd`,** in a build made for that, `fude-net` passed on both and the desktop login on
  x86. `ask` said `ask: there is no model service here`.
- **With a real model** on the Mac, in a build made for that, `fude-net` passed on both. [Check
  asking](../assistant/model-checks.md#the-trial-with-a-real-model) has the questions and the times.

The code of `llmd`, `sumi-ai` and `ask` changed after these runs, and the steps from `n54.out` on
came later the same day. `fude-net` alone passed with the code of `f0c657ee` on both, `n41.out` to
`n63.out` included. The last line came 183 s into the guest on x86 and 189 s on aarch64. The boot
may take 300 s. x86 has no command for one Fude boot, so that run used a trial one.

### Housekeeping, 23 December 2026

The working changes based on `cecb03fc` passed both full per-architecture
suites with `cargo xtask --arch x86_64 test --jobs 2` and
`cargo xtask --arch aarch64 test --jobs 2`. Both ran the same code diff
and every configured host test. Each reported 5,201 host tests passed,
17 ignored and zero failures. x86 passed 474 normal kernel tests, 18
expected panics and four individual kernel checks, with 78 timed boot
cases in 1,994.0 s. ARM passed 458 normal kernel tests, 11 expected
panics and four individual kernel checks, with 51 timed service boots
in 1,654.6 s.

Both resolutions of the terminal and graphical login passed on both
architectures. The terminal checks follow the cascaded window positions
and the command-draft prompt, and the graphical selection check moves
the pointer clear of the compared text. The HD graphical login
freezes its protected backdrop within the revised display quota.

The separate `desktop-pressure --arch x86_64` qualification case remains
open. The standard 128 MiB fixture refused the 8 MiB restore with
`NO_SPACE`. An experiment with a 144 MiB disk restored the file. The scratch
fill reached exhaustion, removed its files and committed its proof.
The later Veto launch timed out. The stopped pool was clean, but the
C source contained only its final line and no executable had been
installed. The cause of the incomplete source is unverified. The
fixture still uses 128 MiB. The additional all-architecture qualification
checks have no fresh pass.

On 26 December 2026 that restore passed on the 128 MiB disk, on both
architectures, after its room was counted for the whole job. The case still
fails, at two later places. After a restart the pool opened only after 7 to
10 s on x86, and not within 35 s on ARM: opening reads the shared trees again for each kept
root. On x86 the Veto launch was refused. On a copy of that disk a
save of 100 bytes to the desktop's own storage found no room, while deleted
files still waited for release, so that is its likely cause.

### Phase 12, 23 December 2026

Both architectures ran with the code of `25b58573`, under TCG, three boots at a
time. aarch64 ran every kernel test and then `test --boots`, and all passed: 461
normal kernel tests, 11 expected panics, the four checks that need a boot of their own,
and every boot (1222.6 s). x86 ran the full `test` (1517.8 s): 5,350 host tests
passed and 17 were ignored, 477 normal kernel tests, 18 expected panics and the
four checks passed, and so did every boot but `graphical-hd`
([below](#failures-you-can-expect-that-are-not-networkings)).

- **The clock.** `clockd` logged the date in every boot: that day's, or in
  `login-accounts` the one the boot sets. `selftest wall_clock passed` came in
  the services boot. In `fude-keys` and in the desktop terminal, `uptime` gave the real
  year.
- **Login boot** (aarch64 110.6 s, x86 110.3 s). `fetch` got `sumi tls ok` from port
  8443. It refused 8444 to 8447, each with its own message, and removed the page that
  8448 cut short. Without `--ca-cert` it did not trust 8443. `tlsfake` logged the
  alert of the table above for each. `net sockets -a` listed all six ports. The root job
  had 107,127 frames on x86 and 107,501 on aarch64, on machines with 512 MiB.
- **`fude-net`** (aarch64 125.4 s, x86 116.7 s). 8 MiB came whole over `https`, twice. An
  authority was added with `sudo tee` and the page came, also under `only net`.
  Then it was blocked, and the page was refused, also with `--ca-cert` and under
  `only net`.
- **Speed.** `/big`, 8 MiB, took 142 ms on x86 and 1409 ms on aarch64, both under TCG.
  With the Mac's own CPU (HVF) it took 135 ms on aarch64, in a `fude-net` boot alone.
  These times are measurements: they depend on the machine, and no boot checks them.

Two faults showed in earlier runs of the same day, on the branch before its last
rebase (those commits are not in `main`):

- `/big` took about 3.1 s on both architectures. The cause was delayed ACKs on `lo`
  ([`netd`](../../internals/networking/netd.md#loopback-and-the-machines-own-address)).
  The host test `loopback_bulk_never_waits_for_a_delayed_ack` guards it.
- `tlsfake` logged `unexpected end of file` for each server that `fetch` refused.
  `write_vectored` sent only its first buffer, so the alert stayed behind. The login
  boot now waits for the alerts.

### Milestone 5, 22 December 2026

Both architectures ran with the milestone's code, commit `4ad9f760`, and nothing
else busy on the machine. aarch64 ran `test --boots` (1035.4 s) and `ktest all`.
x86 ran the full `test` (1255.2 s), without the two host tests that fail on main.

| Seconds into the login boot | aarch64 | x86 |
| --- | --- | --- |
| `stdnet: tcp_loopback ok`, its first case | 0.9 | 0.8 |
| `stdnet: done` | 2.4 | 1.9 |
| `netcheck: transfer started` | 0.9 | 4.5 |
| `test logged in on 2 (session 1)` | 8.9 | 9.8 |
| `netcheck: driver restart mid-transfer ok` and `netcheck: done` | 13.7 | 15.2 |

The login boots took 81.5 s on aarch64 and 82.2 s on x86, the `fude-net` boots
72.4 s and 68.8 s. Every case of `stdnet` held, and `stdnet-nonet` logged
`no_network ok`. The steps of `nc` and `fetch`, which now use `std::net`, passed
as before.

The same boots passed as in milestone 4. The six that failed on aarch64 and the
four on x86 are in the list
[below](#failures-you-can-expect-that-are-not-networkings). All kernel tests
passed. aarch64 ran 473: 458 in one boot, and 15 in a boot each. x86 ran 474 in one
boot, and more in a boot each.

An earlier aarch64 run that day, on `712e637f`, shared the machine with builds.
There `login-persist` stopped at step 54, with the menu of `kura restore` still
open. The script types into that menu after fixed pauses. In the quiet run it
passed that step and failed at step 68, as always. So run the boots on a quiet
machine before you look for a cause.

The same runs were repeated the same day with KuraFS stage 7 merged in (commit
`aaa8a993`): aarch64 in 1130.5 s, x86 in 1345.3 s, without the three host tests
that fail on main. Every case of `stdnet` held again, and the kernel tests gave
the same totals. `login-persist`, `rescue-export` and `rescue-export-pool` now
passed. Only `graphical-hd`, `terminal` and `terminal-hd` failed, on both
architectures, as in the list below.

One password check took 942 ms in the x86 run on `4ad9f760`, over the 800 ms at which xtask
warns. It was one of 212, and their median was about 510 ms, as in milestone 4.

### Milestone 4, 22 December 2026

Both architectures ran `test --boots` with the milestone's final code, commit
`9c132226`: aarch64 in 911.3 s, x86 in 836.8 s. The services, login, `fude-net`
and `graphical` boots passed on both.

| Seconds into the login boot | aarch64 | x86 |
| --- | --- | --- |
| `netcheck: transfer started` | 1.1 | 4.5 |
| `test logged in on 2 (session 1)` | 8.8 | 9.8 |
| The restart grant | 11.4 | 12.7 |
| `netcheck: driver restart mid-transfer ok` and `netcheck: done` | 13.9 | 15.2 |

The login boots took 81.1 s on aarch64 and 82.1 s on x86. They also showed the
following. The times are aarch64's, then x86's.

- `ping -c 10 -W 1000 10.0.2.99` lost all ten and exited with 2 (31.7 s, 33.1 s),
  without `No buffer space available`. `fetch` from 10.0.2.101 worked right
  after it (33.7 s, 35.0 s).
- `nc -z 127.0.0.1 80`, without `-v`, printed its `succeeded!` line.
- `net static net0 10.0.2.15/24` logged `netd: net0 reconfigured` (56.2 s,
  59.5 s). With no gateway, `ping -c 1 8.8.8.8` said `No route to host`.
  `net dhcp net0` brought a lease back (59.3 s, 62.9 s).

In the `fude-net` boots (71.4 s and 67.0 s), **Ctrl+C** on `fetch` printed
`fetch: transfer interrupted; n25.out was removed`, with exit code 1, and the
file was gone.

On aarch64, 43 boots passed and six failed. On x86, 45 passed and four failed.
All the failures are in the list
[below](#failures-you-can-expect-that-are-not-networkings). No lease in these
runs named a gateway outside its network, so what `netd` does with one is tested
on the host only.

The kernel tests last ran earlier that day, before the last change to `netd`:
467 passed in aarch64's `ktest all` (`9502bcf4`), and 468 in x86's full `test`
(`89c8b52e`), besides its boots of a single test. aarch64's `boot-check` passed
too. The host tests of the x86 run left out the two that fail on main.

### Milestone 3, 21 December 2026

ARM had no card then, so its checks took another form that no longer exists.

- **x86 login boot.** Logged in this order: `netcheck: transfer started`
  at 4.3 s, `test logged in on 2 (session 1)` at 9.7 s, the restart grant
  at 12.6 s, `devd virtio-net crashed (killed); restart 1 of 5 in 100 ms`,
  `checker devctl  restarted virtio-net`, then
  `netcheck: driver restart mid-transfer ok` and `netcheck: done` at
  15.0 s. `dnscheck` logged every x86 line. `dnsd` logged
  `dnsd: dropped a reply with another id` before
  `dnscheck: spoofed.test 10.0.2.78 ok`.
- **aarch64 login boot.** `dnscheck: no DNS server ok` came after about
  28 s.
- **Milestone 3 fix wave.** Its changes to the `dnsd` program ran in no guest
  boot of milestone 3. They have run in milestone 4's. NET9 says which of
  their paths did not.

## Failures you can expect that are not networking's

These observations come from the runs of milestones 4 and 5, of phase 12 and of
24 December 2026. For
new runs, compare against the actual starting revision. Recheck any failure of a
Kura boot using the [focused KuraFS cases](../kurafs/qualification.md). The
[open items](../../superpowers/plans/2026-12-19-sumi-phase11-followups.md)
record each one.

- **Other boots of the login image.** They have no forwards, so they log a `netcheck: FAIL echo through 10.0.2.100:7: …` line and
  `netcheck crashed (exited with 1)`. Their checks ignore this by design.
  Every stop of a login-image boot also logs
  `dnsfake did not stop within 2 s; killed`, and that `httpfake`, `ncpeer`,
  `tlsfake` and `llmfake` did not stop within 1 s. A short boot may log the same for `dnscheck`.
- **Screen-pixel timeouts.** `terminal` and `terminal-hd` (both
  architectures, step 49) and `graphical-hd` (x86, step 153) failed with
  `timed out waiting for screen pixels`. In milestone 4's last run x86's `terminal`
  said `monitor timed out` at that step. The housekeeping checks above traced the failures to stale
  window coordinates and the pointer covering the compared word. The
  same boots failed in milestone 3, `graphical-hd` then at step 150: three
  steps have been added before it.
- **`graphical-hd` typed before the window had switched.** On x86 it failed in the full
  run of phase 12 with `timed out waiting for screen pixels` (`switched.ppm`), and once
  more alone, waiting for `mapped: 2`. Near its end the first login sends Super-Tab, waits a
  fixed 430 ms and types `exit`. When the switch took longer, the first letters were
  lost, so the terminal stayed open and the windows that came back were not the expected ones. In
  the first failure, `before-lock-menu.ppm` shows `command not found: xit`. Alone it passed 7
  times of 8 with phase 12 and 5 of 5 on `5ea70a4f`, without it. In the runs that
  passed, the switch took as long on both. aarch64 passed. `windowd` now keeps keys typed
  during a switch by keyboard for the new window
  ([D7e](../../invariants.md#11-services-phase-6)). With this change `graphical-hd` passed on both
  architectures on 24 December 2026. On 25 December, on a Mac at a load of 46, `exit` was lost
  again. Most likely the window did not show within 2 seconds after the switch, which was the
  limit then, so `windowd` dropped the keys. Now they wait up to 10 seconds, and when keys are
  dropped the log says `keys dropped`. The boot no longer types `exit` after 430 ms. It waits until
  it sees the window in front, and then until the window is gone. So this step no longer tests that
  keys wait for the window. What still does is an earlier Super-Tab of the same login: the boot
  types a command 440 ms after it and then waits for the picture that the command leaves. The times
  themselves are checked by host tests of `windowd`, among them
  `keys_wait_two_seconds_for_the_answer_and_ten_for_the_picture`.
- **`graphical` looked for the end of a drag too early.** On aarch64 it failed on
  24 December 2026 with `cancel drag indicator`. The boot cancels a drag, lets the mouse button go
  and checks that the mark at the drop place is gone. It took its picture 330 ms after the button. On
  a busy Mac the window's next frame came only after 480 ms, so the mark was still there. The boot
  now waits up to 4 s for the place to look as it did before the drag. With this
  change `graphical` passed on both architectures on 24 December 2026. A mark that stays longer is a
  new fault.
- **`desk-hd` ran out of memory for a test program.** On x86 it failed on 24 December 2026 with
  `bundle check failed tray spawn /boot/bin/gallery not enough memory`. The limit is the one that this
  test gives `appd`, and not one of the product. aarch64 passed. While a program starts from `/boot`
  its file counts twice, and the test program `gallery` had grown. The boot alone failed at the
  same place again, with 1,716 of its 3,088 frames in use and a start that needs about 1,380 more.
  The limit is 3,584 frames now. With it `desk-hd` passed twice and `desk` once on x86 with the code
  of `e751a628`. With the code of `674ab333` `desk-hd` passed on x86 and aarch64, and `desk` on x86.
  All this was on the same day. When the test programs grow too large again, the boot does not start:
  building the image ends with one of two refusals, which give the pages and the limit. If the
  growth is intended, raise the limit that the refusal names. `the tray of the desktop test boots
  may not start` means the limit of `appd` in
  [`desktop-clients.conf`](../../../user/testconf/desktop-clients.conf), where the rule stands.
  `the panel and the tray of the desktop test boots may not start` comes when `gallery` has more
  than 910 pages. It means the 1,024 frames of their own jobs, in
  [`editor.rs`](../../../user-std/appd/src/fixture/editor.rs). A higher limit of `appd` does not help
  there.
- **The admin box without its backdrop.** `graphical-hd` (aarch64) failed with
  `admin box: bare desk behind the dialog`, after `dispd` logged
  `dialog backdrop: no memory, desk shown`. `desk-hd` logged that line too and
  passed. The housekeeping graphical login adds 2,560 display frames and
  passed the full backdrop check on both architectures.
- **Kura boots, before stage 7 only.** `login-persist` (both architectures) and
  `rescue-export` and `rescue-export-pool` (aarch64) failed in every run before
  KuraFS stage 7 was merged, milestone 5's on `4ad9f760` included. They pass
  since then, so a failure there is new. On a busy machine `login-persist` can
  still stop at the menu of `kura restore`. The older record names `kura.clean … failed (Kura plan rejected)`
  at step 68 and `cannot start virtio-blk1: device: Invalid`.

A failure that is not on this list, or one of these that fails in a new
way, needs investigation before you call the run good.

## Retain the evidence and clean up

Whether the run passed or failed:

1. Release the lock: `rm -r .superpowers/qemu.lock` in the primary
   checkout. Confirm that `ls .superpowers/qemu.lock` now fails.
2. Confirm that no QEMU you started is still running, with
   `pgrep -fl qemu-system`. Stop only your own processes.
3. Keep the transcript with the revision, the jobs value and the
   architecture. Redact local paths before you share it. The log holds the
   test account's name but never its password.
4. When the transcript is no longer needed, remove it. The boot
   directories under `target/sumi/boots/` and `target/arm-boots/` are
   recreated by the next run. You may delete them to reclaim space.

Record, for each architecture: the revision, the commands, which boots
passed, each failure with its reason, which known failures appeared and
anything skipped. To find the host tests that pin these lines, see
[changing Sumi networking](../../contributing/networking/networking-changes.md).
