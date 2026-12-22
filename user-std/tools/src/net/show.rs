//! Showing what `netd` answered: text, each line ended.

use std::net::Ipv4Addr;

use sumi_net::{FileState, GrantList, Iface, Ipv4, Proto, SocketList, SocketRow, StatusReply};
use sumi_proto::net::{Kind, MAX_PREFIX};

use super::LO;

pub(super) fn addr_text(addr: Ipv4) -> String {
    Ipv4Addr::from(addr).to_string()
}

fn mac_text(mac: [u8; 6]) -> String {
    mac.map(|b| format!("{b:02x}")).join(":")
}

fn endpoint_text((addr, port): (Ipv4, u16)) -> String {
    format!("{}:{port}", addr_text(addr))
}

/// One interface in a line, its name padded to `width`: its state, its Ethernet address, and
/// while it is up its address and where that came from. An interface that is up with no address
/// can only be waiting for DHCP: a fixed one applies at once. `lo` has only an address: the
/// Ethernet address `netd` gives it is made up.
pub(super) fn iface_line(iface: &Iface, width: usize) -> String {
    let real = iface.name != LO;
    let mut line = format!("{:<width$}  ", iface.name);
    line += if iface.up { "up" } else { "down" };
    if real {
        line += &format!("  {}", mac_text(iface.mac));
    }
    match iface.addr {
        Some((addr, prefix)) if iface.up => {
            line += &format!("  {}/{prefix}", addr_text(addr));
            if real && iface.dhcp {
                line += &format!("  dhcp, lease {} s", iface.lease_s);
            } else if real {
                line += "  static";
            }
        }
        None if iface.up => line += "  no address yet, waiting for DHCP",
        _ => {}
    }
    line + "\n"
}

/// The interfaces in the order they are shown, `lo` last (`netd` lists it first), and the
/// width of the longest name.
pub(super) fn in_order(status: &StatusReply) -> (Vec<&Iface>, usize) {
    let mut ifaces: Vec<&Iface> = status.interfaces.iter().collect();
    ifaces.sort_by_key(|i| i.name == LO);
    let width = ifaces.iter().map(|i| i.name.len()).max().unwrap_or(0);
    (ifaces, width)
}

/// `net`: every interface with its gateway, DNS servers and counters, whether pings are
/// answered, and how the settings stand against `/etc/net.conf`.
#[must_use]
pub fn show_summary(status: &StatusReply) -> String {
    let (ifaces, width) = in_order(status);
    let indent = " ".repeat(width + 2);
    let mut text = String::new();
    for i in ifaces {
        text += &iface_line(i, width);
        if i.name == LO {
            continue;
        }
        let mut reach = Vec::new();
        if let Some(gateway) = i.gateway {
            reach.push(format!("gateway {}", addr_text(gateway)));
        }
        if !i.dns.is_empty() {
            let servers: Vec<String> = i.dns.iter().map(|&d| addr_text(d)).collect();
            reach.push(format!("dns {}", servers.join(" ")));
        }
        if !reach.is_empty() {
            text += &format!("{indent}{}\n", reach.join("  "));
        }
        text += &format!(
            "{indent}rx {}  tx {}  dropped {}  driver restarts {}\n",
            i.rx_frames, i.tx_frames, i.rx_dropped, i.driver_restarts
        );
    }
    text += if status.answer_ping {
        "pings: answered\n"
    } else {
        "pings: not answered\n"
    };
    text + &settings_line(&status.file)
}

/// How the running settings stand against `/etc/net.conf`.
pub(super) fn settings_line(file: &FileState) -> String {
    let stand = match file {
        FileState::Same => "same as /etc/net.conf".into(),
        FileState::Differs => "changed since boot; net save keeps them".into(),
        FileState::Missing => "no /etc/net.conf; defaults".into(),
        FileState::Refused { line: 0 } => "/etc/net.conf could not be read; defaults".into(),
        FileState::Refused { line } => {
            format!("/etc/net.conf was refused (line {line}); defaults")
        }
    };
    format!("settings: {stand}\n")
}

/// `net if`: a line an interface.
#[must_use]
pub fn show_interfaces(status: &StatusReply) -> String {
    let (ifaces, width) = in_order(status);
    ifaces.iter().map(|i| iface_line(i, width)).collect()
}

/// The bits of an address that name its network, for a prefix of `prefix`.
pub(super) fn netmask(prefix: u8) -> u32 {
    u32::MAX
        .checked_shl(32 - u32::from(prefix.min(MAX_PREFIX)))
        .unwrap_or(0)
}

/// `ifconfig`'s lines for one interface, in BSD's shape: only what `netd` has (`UP` is the one
/// flag), and as in [`iface_line`] no Ethernet address for `lo`. A network of one or two
/// addresses has no broadcast address, and `lo` broadcasts nothing.
#[must_use]
pub fn show_ifconfig(iface: &Iface) -> String {
    /// `netd` does not report these: an Ethernet frame's, and its loopback device's.
    const ETHERNET_MTU: u32 = 1500;
    const LO_MTU: u32 = 65535;
    let real = iface.name != LO;
    let flags = if iface.up { "UP" } else { "" };
    let mtu = if real { ETHERNET_MTU } else { LO_MTU };
    let mut text = format!("{}: flags=<{flags}> mtu {mtu}\n", iface.name);
    if real {
        text += &format!("\tether {}\n", mac_text(iface.mac));
    }
    if let Some((addr, prefix)) = iface.addr {
        let mask = netmask(prefix);
        text += &format!("\tinet {} netmask {mask:#010x}", addr_text(addr));
        if real && prefix < 31 {
            let broadcast = Ipv4Addr::from(u32::from_be_bytes(addr) | !mask);
            text += &format!(" broadcast {broadcast}");
        }
        text += "\n";
    }
    text
}

/// `lines`, or `none` in their place.
fn or_none(lines: String, none: &str) -> String {
    if lines.is_empty() {
        format!("{none}\n")
    } else {
        lines
    }
}

/// `net route`: the default route.
#[must_use]
pub fn show_route(status: &StatusReply) -> String {
    let route = |i: &Iface| {
        let gateway = addr_text(i.gateway?);
        Some(format!("default via {gateway} dev {}\n", i.name))
    };
    let routes = status.interfaces.iter().filter_map(route).collect();
    or_none(routes, "no default route")
}

/// `net dns`: a DNS server a line.
#[must_use]
pub fn show_dns(status: &StatusReply) -> String {
    let servers = status.interfaces.iter().flat_map(|i| &i.dns);
    let lines = servers.map(|&d| addr_text(d) + "\n").collect();
    or_none(lines, "no DNS servers")
}

/// The word for a TCP state (`SocketRow::state`: `netd`'s `state_code`, in RFC 793's order).
fn tcp_state(state: u8) -> String {
    const STATES: [&str; 11] = [
        "closed",
        "listen",
        "syn-sent",
        "syn-received",
        "established",
        "fin-wait-1",
        "fin-wait-2",
        "close-wait",
        "closing",
        "last-ack",
        "time-wait",
    ];
    STATES
        .get(usize::from(state))
        .map_or_else(|| format!("state {state}"), |s| (*s).into())
}

fn socket_line(row: &SocketRow) -> String {
    let proto = match row.kind {
        Kind::TcpStream | Kind::TcpListener => "tcp",
        Kind::Udp => "udp",
        // It has no port and no address of its own.
        Kind::Echo => return "icmp  echo\n".into(),
    };
    let mut fields = vec![proto.into(), endpoint_text(row.local)];
    fields.extend(row.peer.map(endpoint_text));
    if proto == "tcp" {
        fields.push(tcp_state(row.state));
    }
    fields.join("  ") + "\n"
}

/// `net sockets`: a socket a line, its protocol, its own end, its peer's if it has one, and a
/// TCP socket's state.
#[must_use]
pub fn show_sockets(list: &SocketList) -> String {
    let lines = list.sockets.iter().map(socket_line).collect();
    or_none(lines, "no open sockets")
}

/// `net sockets -a`: [`show_sockets`] with the number of the socket's app first.
#[must_use]
pub fn show_every_socket(list: &SocketList) -> String {
    let line = |row: &SocketRow| format!("{}  {}", row.app, socket_line(row));
    or_none(list.sockets.iter().map(line).collect(), "no open sockets")
}

/// `net grants`: a listen grant a line.
#[must_use]
pub fn show_grants(list: &GrantList) -> String {
    let line = |&(proto, port): &(Proto, u16)| match proto {
        Proto::Tcp => format!("tcp {port}\n"),
        Proto::Udp => format!("udp {port}\n"),
    };
    or_none(list.grants.iter().map(line).collect(), "no listen grants")
}

#[cfg(test)]
mod tests {
    use super::super::fixtures::{DNS, GATEWAY, lo, net0, net0_down, status};
    use super::*;

    #[test]
    fn summary_shows_each_interface() {
        let dhcp = status(vec![lo(), net0()], FileState::Same);
        assert_eq!(
            show_summary(&dhcp),
            "\
net0  up  52:54:00:12:34:56  10.0.2.15/24  dhcp, lease 86400 s
      gateway 10.0.2.2  dns 10.0.2.3
      rx 120  tx 98  dropped 0  driver restarts 0
lo    up  127.0.0.1/8
pings: answered
settings: same as /etc/net.conf
"
        );
        assert_eq!(
            show_interfaces(&dhcp),
            "\
net0  up  52:54:00:12:34:56  10.0.2.15/24  dhcp, lease 86400 s
lo    up  127.0.0.1/8
"
        );
        assert_eq!(show_route(&dhcp), "default via 10.0.2.2 dev net0\n");
        assert_eq!(show_dns(&dhcp), "10.0.2.3\n");

        let down = status(vec![lo(), net0_down()], FileState::Same);
        assert_eq!(
            show_summary(&down),
            "\
net0  down  52:54:00:12:34:56
      rx 120  tx 98  dropped 0  driver restarts 0
lo    up  127.0.0.1/8
pings: answered
settings: same as /etc/net.conf
"
        );
        assert_eq!(show_route(&down), "no default route\n");
        assert_eq!(show_dns(&down), "no DNS servers\n");

        let fixed = Iface {
            dhcp: false,
            lease_s: 0,
            dns: vec![DNS, [1, 1, 1, 1]],
            ..net0()
        };
        let fixed = status(vec![lo(), fixed], FileState::Same);
        assert!(show_summary(&fixed).starts_with(
            "net0  up  52:54:00:12:34:56  10.0.2.15/24  static\n      \
             gateway 10.0.2.2  dns 10.0.2.3 1.1.1.1\n"
        ));
        assert_eq!(show_dns(&fixed), "10.0.2.3\n1.1.1.1\n");

        // Up, and waiting for a lease.
        let waiting = Iface {
            up: true,
            ..net0_down()
        };
        assert_eq!(
            show_interfaces(&status(vec![waiting], FileState::Same)),
            "net0  up  52:54:00:12:34:56  no address yet, waiting for DHCP\n"
        );
        // No network device.
        assert_eq!(
            show_interfaces(&status(vec![lo()], FileState::Same)),
            "lo  up  127.0.0.1/8\n"
        );
    }

    #[test]
    fn sockets_and_grants_are_one_a_line() {
        let row = |app, kind, local, peer, state| SocketRow {
            app,
            kind,
            local,
            peer,
            state,
        };
        let list = SocketList {
            sockets: vec![
                row(7, Kind::TcpListener, ([127, 0, 0, 1], 7000), None, 1),
                row(9, Kind::Udp, ([0; 4], 53000), Some((DNS, 53)), 0),
                row(9, Kind::Udp, ([0; 4], 68), None, 0),
                row(
                    12,
                    Kind::TcpStream,
                    ([10, 0, 2, 15], 49152),
                    Some((GATEWAY, 80)),
                    4,
                ),
                row(12, Kind::TcpStream, ([0; 4], 0), None, 99),
                row(13, Kind::Echo, ([0; 4], 0), None, 0),
            ],
        };
        assert_eq!(
            show_sockets(&list),
            "\
tcp  127.0.0.1:7000  listen
udp  0.0.0.0:53000  10.0.2.3:53
udp  0.0.0.0:68
tcp  10.0.2.15:49152  10.0.2.2:80  established
tcp  0.0.0.0:0  state 99
icmp  echo
"
        );
        assert!(
            show_every_socket(&list).starts_with(
                "7  tcp  127.0.0.1:7000  listen\n9  udp  0.0.0.0:53000  10.0.2.3:53\n"
            )
        );
        let none = SocketList {
            sockets: Vec::new(),
        };
        assert_eq!(show_sockets(&none), "no open sockets\n");
        assert_eq!(show_every_socket(&none), "no open sockets\n");

        let grants = GrantList {
            grants: vec![(Proto::Tcp, 8080), (Proto::Udp, 53)],
        };
        assert_eq!(show_grants(&grants), "tcp 8080\nudp 53\n");
        let none = GrantList { grants: Vec::new() };
        assert_eq!(show_grants(&none), "no listen grants\n");
    }

    #[test]
    fn summary_says_how_the_file_stands() {
        for (file, line) in [
            (FileState::Same, "settings: same as /etc/net.conf"),
            (
                FileState::Differs,
                "settings: changed since boot; net save keeps them",
            ),
            (FileState::Missing, "settings: no /etc/net.conf; defaults"),
            (
                FileState::Refused { line: 3 },
                "settings: /etc/net.conf was refused (line 3); defaults",
            ),
            // `netd` gives line 0 for a file it could not read.
            (
                FileState::Refused { line: 0 },
                "settings: /etc/net.conf could not be read; defaults",
            ),
        ] {
            let summary = show_summary(&status(vec![lo()], file));
            assert_eq!(summary.lines().last(), Some(line));
        }
    }

    #[test]
    fn summary_shows_pings_off() {
        let mut quiet = status(vec![lo(), net0()], FileState::Same);
        quiet.answer_ping = false;
        let summary = show_summary(&quiet);
        assert!(summary.contains("\npings: not answered\n"), "{summary}");
    }

    #[test]
    fn ifconfig_output_is_bsd_shaped() {
        assert_eq!(
            show_ifconfig(&net0()),
            "net0: flags=<UP> mtu 1500\n\
             \tether 52:54:00:12:34:56\n\
             \tinet 10.0.2.15 netmask 0xffffff00 broadcast 10.0.2.255\n"
        );
        assert_eq!(
            show_ifconfig(&lo()),
            "lo: flags=<UP> mtu 65535\n\tinet 127.0.0.1 netmask 0xff000000\n"
        );
        assert_eq!(
            show_ifconfig(&net0_down()),
            "net0: flags=<> mtu 1500\n\tether 52:54:00:12:34:56\n"
        );
        // A network of one or two addresses has no broadcast address.
        for (prefix, inet) in [
            (
                0,
                "inet 10.0.2.15 netmask 0x00000000 broadcast 255.255.255.255",
            ),
            (30, "inet 10.0.2.15 netmask 0xfffffffc broadcast 10.0.2.15"),
            (31, "inet 10.0.2.15 netmask 0xfffffffe"),
            (32, "inet 10.0.2.15 netmask 0xffffffff"),
        ] {
            let net0 = Iface {
                addr: Some(([10, 0, 2, 15], prefix)),
                ..net0()
            };
            let text = show_ifconfig(&net0);
            assert_eq!(text.lines().last(), Some(format!("\t{inet}").as_str()));
        }
    }
}
