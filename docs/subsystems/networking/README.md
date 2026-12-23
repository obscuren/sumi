# Networking

Sumi's network is IPv4 over one QEMU card, on x86 and on ARM. Four parts
share the work, each a separate program or crate with its own boundary.

- **`virtio-net`** is the card's driver. `devd` starts it, and it moves raw
  Ethernet frames through `/dev/net0`. Only `netd` may open that node.
- **`netd`** is the network service at `/svc/net`. It runs the TCP/IP stack
  (smoltcp), gets an address by DHCP or from `/etc/net.conf`, and serves
  sockets. Listening where other machines can reach needs a listen grant.
  A changed setting lasts until `netd` stops, unless `net save` writes it.
  Changing a setting needs a configure grant, which `privd` hands out for
  the `net.configure` action, or the admin node `/admin/net`.
- **`dnsd`** is the name service at `/svc/dns`. It turns a name into IPv4
  addresses from `localhost`, `/etc/hosts`, its cache and the DNS servers
  `netd` reports. It is an ordinary `netd` client and holds no grant.
- **`sumi-net`** is the client crate that reaches both services. It is internal.
  Programs use Rust's `std::net`, which is built on it. `dnsd` and the tools
  that need more than `std::net` offers use the crate itself.
- **`sumi-tls`** is the library for secure connections over `std::net`, used by
  `fetch` for `https`. It reads whom to trust from `/sys/share/certs` and
  `/etc/certs`, where administrators add and block authorities. No service is
  involved.

People use the network through six commands in `user-std/tools`: `net`,
`ifconfig`, `ping`, `host`, `nc` and `fetch`. They hold no authority of their
own and ask `privd` for a grant when one is needed. In Fude, `only net` gives
a single command the network, and with it the certificate folders.

Some terms recur on every page. An *interface* is `lo` or `net0`. A *listen
grant* is a channel `netd` serves that lets one app bind one protocol and
port outside loopback. A *try* is one DNS query sent to one server.

To change behavior, start with the
[networking design](../../superpowers/specs/2026-12-19-sumi-phase11-networking-design.md)
and the invariants below, then the milestone plan for the part you touch.

## Reading paths

Start with the page for your role. Each says which revision it was checked against.

<!-- sumi:topics:start -->

- users · [Use the network](../../users/networking/network-tools.md) (current)
- developers · [Use the network with std::net](../../developers/networking/std-net.md) (current)
- developers · [Sockets with the internal sumi-net crate](../../developers/networking/sockets.md) (current)
- developers · [Resolving names](../../developers/networking/resolving-names.md) (current)
- administration · [How the network gets its settings](../../administration/networking/network-settings.md) (current)
- administration · [How names are resolved](../../administration/networking/name-resolution.md) (current)
- administration · [Decide who may listen on the network](../../administration/networking/listen-grants.md) (current)
- administration · [Decide whom programs trust for https](../../administration/networking/trusted-authorities.md) (current)
- internals · [virtio-net: frames across a trust boundary](../../internals/networking/virtio-net.md) (current)
- internals · [netd: a TCP/IP stack as a service](../../internals/networking/netd.md) (current)
- internals · [dnsd: trusting no reply](../../internals/networking/dnsd.md) (current)
- contributing · [Change Sumi networking without widening who can reach what](../../contributing/networking/networking-changes.md) (current)
- engineering · [Run the guest network checks and read their verdict](../../engineering/networking/guest-network-checks.md) (current)
- reference · [Network commands](../../reference/networking/network-commands.md) (current)
- reference · [/etc/net.conf](../../reference/networking/net-conf.md) (current)
- reference · [/etc/hosts](../../reference/networking/hosts-file.md) (current)
- reference · [The /svc/net protocol](../../reference/networking/net-service-protocol.md) (current)
- reference · [The /svc/dns protocol](../../reference/networking/dns-service-protocol.md) (current)

<!-- sumi:topics:end -->

## Contracts and evidence

The network invariants, NET1 onwards, are in
[the invariants, section 18](../../invariants.md#18-network-phase-11). NET4
covers listen grants, NET5 who may change settings, NET9 which DNS replies
`dnsd` accepts, NET10 the machine's own addresses and NET11 machines that do
not answer. NET12 to NET14 cover TLS: what is read before a connection, blocked
keys and who has the certificates. T11 covers `ring`, the cryptography. N2 covers
Fude's `only`. Each entry names its implementation symbols and the tests that
check it.

The paths each service holds are listed in the
[file hierarchy](../../hierarchy.md). The wire formats are
`crates/sumi-proto/src/net.rs`, `crates/sumi-proto/src/netdev.rs` and
`crates/sumi-proto/src/dns.rs`.

Approved decisions are in the
[networking design](../../superpowers/specs/2026-12-19-sumi-phase11-networking-design.md),
including the owner's rulings R1 to R9. The work as scheduled is in the
[milestone 2 plan](../../superpowers/plans/2026-12-20-sumi-phase11-m2-netd.md),
the [milestone 3 plan](../../superpowers/plans/2026-12-21-sumi-phase11-m3-dnsd.md),
the [milestone 4 plan](../../superpowers/plans/2026-12-21-sumi-phase11-m4-tools.md)
with its [additions](../../superpowers/plans/2026-12-22-sumi-phase11-m4-additions.md),
the [milestone 5 plan](../../superpowers/plans/2026-12-22-sumi-phase11-m5-std-net.md)
and the [open items](../../superpowers/plans/2026-12-19-sumi-phase11-followups.md).
TLS is in the [phase 12 design](../../superpowers/specs/2026-12-22-sumi-phase12-https-design.md),
its [plan](../../superpowers/plans/2026-12-22-sumi-phase12b-tls.md) and its
[open items](../../superpowers/plans/2026-12-23-sumi-phase12-followups.md).
