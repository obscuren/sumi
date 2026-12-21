# Networking

Sumi's network is IPv4 over one QEMU card today. Four parts share the work,
each a separate program or crate with its own boundary.

- **`virtio-net`** is the card's driver. `devd` starts it, and it moves raw
  Ethernet frames through `/dev/net0`. Only `netd` may open that node.
- **`netd`** is the network service at `/svc/net`. It runs the TCP/IP stack
  (smoltcp), gets an address by DHCP or from `/etc/net.conf`, and serves
  sockets. Listening where other machines can reach needs a listen grant.
  Changing a setting needs a configure grant, which `privd` hands out for
  the `net.configure` action, or the admin node `/admin/net`.
- **`dnsd`** is the name service at `/svc/dns`. It turns a name into IPv4
  addresses from `localhost`, `/etc/hosts`, its cache and the DNS servers
  `netd` reports. It is an ordinary `netd` client and holds no grant.
- **`sumi-net`** is the client crate that programs, tools and `dnsd` use to
  reach both services. It is internal until `std::net` lands in milestone 5.

Some terms recur on every page. An *interface* is `lo` or `net0`. A *listen
grant* is a channel `netd` serves that lets one app bind one protocol and
port outside loopback. A *try* is one DNS query sent to one server.

To change behavior, start with the
[networking design](../../superpowers/specs/2026-12-19-sumi-phase11-networking-design.md)
and the invariants below, then the milestone plan for the part you touch.

## Reading paths

These pages exist today. Each is a draft and says what it was checked against.

| Reader | Page |
| --- | --- |
| Administrator | [How names are resolved](../../administration/networking/name-resolution.md) |
| Application developer | [Resolving names](../../developers/networking/resolving-names.md) |
| Systems programmer | [`dnsd`: trusting no reply](../../internals/networking/dnsd.md) |

## Contracts and evidence

The network invariants NET1 to NET9 are in
[the invariants, section 18](../../invariants.md#18-network-phase-11). NET4
covers listen grants, NET5 who may change settings and NET9 which DNS replies
`dnsd` accepts. Each entry names its implementation symbols and the tests
that check it.

The paths each service holds are listed in the
[file hierarchy](../../hierarchy.md). The wire formats are
`crates/sumi-proto/src/net.rs`, `crates/sumi-proto/src/netdev.rs` and
`crates/sumi-proto/src/dns.rs`.

Approved decisions are in the
[networking design](../../superpowers/specs/2026-12-19-sumi-phase11-networking-design.md),
including the owner's rulings R1 to R9. The work as scheduled is in the
[milestone 2 plan](../../superpowers/plans/2026-12-20-sumi-phase11-m2-netd.md),
the [milestone 3 plan](../../superpowers/plans/2026-12-21-sumi-phase11-m3-dnsd.md)
and the [open items](../../superpowers/plans/2026-12-19-sumi-phase11-followups.md).
