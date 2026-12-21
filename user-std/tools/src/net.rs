//! What `net` and `ifconfig` share (phase 11 spec §5.6), in four parts that know nothing of each
//! other but their types:
//!
//! - **Reading** what the person typed: addresses ([`parse_addr`], [`parse_cidr`],
//!   [`parse_netmask`]), `net`'s changes ([`parse_change`]) and `ifconfig`'s command line
//!   ([`parse_ifconfig`]). Everything wrong with an address is found here, with the reason,
//!   before `privd` or `netd` is asked anything. The rules are `netd`'s own (its `conf` module,
//!   for `/etc/net.conf`): four decimal numbers with no leading zero (some C libraries read
//!   `010` as octal), a prefix of 0 to 32, a machine's address outside 0/8, 127/8 and 224/3, a
//!   DNS server's also on loopback.
//! - **Showing** what `netd` answered (`show_…`): text, each line ended.
//! - **Making a change** ([`make_change`]; [`run_change`] for `net`, [`run_ifconfig`] for
//!   `ifconfig`) over [`NetOps`]: the grant, the one request on it, then a look at the settings.
//! - **Talking** to `privd` and `netd`: [`Client`], on Sumi only.
//!
//! A change lasts until reboot; `net save` keeps it (ruling R2). `privd` gives the grant
//! (`net.configure IFACE`, after the policy and the admin box); nothing here looks at who runs
//! the tool.

use std::io::Write;
use std::net::Ipv4Addr;

use sumi_net::{
    FileState, GrantList, Iface, Ipv4, Proto, Setting, SocketList, SocketRow, StatusReply,
};
use sumi_proto::net::{IFACE_NAME_MAX, Kind, MAX_DNS, MAX_PREFIX};

#[cfg(target_os = "sumi")]
pub use client::Client;

/// The loopback interface: always up, its settings fixed.
const LO: &str = "lo";
/// The interface whose configure grant `net save` asks for: `netd` takes a `Save` on any
/// configure grant (owner's answer of 21 December 2026).
const SAVE_GRANT: &str = "net0";

// Reading.

/// `text` as a decimal number of at most `max`, with no sign and no leading zero.
fn number(text: &str, max: u8) -> Result<u8, String> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("{text:?} is not a number"));
    }
    if text.len() > 1 && text.starts_with('0') {
        return Err(format!("{text} has a leading zero"));
    }
    text.parse()
        .ok()
        .filter(|&n| n <= max)
        .ok_or_else(|| format!("{text} is more than {max}"))
}

/// Four numbers of 0 to 255 with dots between, whatever they mean.
fn parse_quad(text: &str) -> Result<Ipv4, String> {
    let parts: Vec<&str> = text.split('.').collect();
    if parts.len() != 4 {
        return Err(format!("{text}: expected four numbers, as in 10.0.2.15"));
    }
    let mut quad = [0; 4];
    for (byte, part) in quad.iter_mut().zip(parts) {
        *byte = number(part, u8::MAX).map_err(|why| format!("{text}: {why}"))?;
    }
    Ok(quad)
}

/// The address of a machine on a network (an interface's, a gateway's).
///
/// # Errors
///
/// What is wrong with `text`, for the person: not an address, or one no machine can have (0/8,
/// loopback, multicast, reserved, broadcast).
pub fn parse_addr(text: &str) -> Result<Ipv4, String> {
    let addr = parse_quad(text)?;
    if addr[0] == 0 || addr[0] == 127 || addr[0] >= 224 {
        return Err(format!("{text}: not an address a machine can have"));
    }
    Ok(addr)
}

/// A DNS server's address: a machine's, or a resolver on loopback.
fn parse_dns_server(text: &str) -> Result<Ipv4, String> {
    match parse_quad(text)? {
        addr if addr[0] == 127 => Ok(addr),
        _ => parse_addr(text),
    }
}

/// `ADDR/N`: a machine's address and its prefix length.
///
/// # Errors
///
/// What is wrong with `text`, for the person.
pub fn parse_cidr(text: &str) -> Result<(Ipv4, u8), String> {
    let (addr, prefix) = text
        .split_once('/')
        .ok_or_else(|| format!("{text}: expected ADDR/N, as in 10.0.2.15/24"))?;
    let addr = parse_addr(addr)?;
    let prefix = number(prefix, MAX_PREFIX).map_err(|why| format!("{text}: {why}"))?;
    Ok((addr, prefix))
}

/// A netmask (`255.255.255.0`) as the prefix length it means (24).
///
/// # Errors
///
/// What is wrong with `text`, for the person: not four numbers, or a mask with holes.
pub fn parse_netmask(text: &str) -> Result<u8, String> {
    let mask = u32::from_be_bytes(parse_quad(text)?);
    let ones = mask.leading_ones();
    if ones != mask.count_ones() {
        return Err(format!(
            "{text}: not a netmask: its one bits must come first"
        ));
    }
    // At most 32: fits.
    Ok(ones as u8)
}

/// An interface whose settings can be changed: a frame device's, `net` and a number.
fn parse_iface(name: &str) -> Result<String, String> {
    if name == LO {
        return Err(format!("{LO}: its settings are fixed"));
    }
    let numbered = name
        .strip_prefix("net")
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    if !numbered || name.len() > IFACE_NAME_MAX {
        return Err(format!("{name}: not an interface name, as net0 is"));
    }
    Ok(name.to_owned())
}

/// A change to the network's settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// Give `iface` this setting.
    Configure { iface: String, setting: Setting },
    /// Ask DHCP for a new lease on `iface`.
    Renew { iface: String },
    /// Keep every interface's running settings in `/etc/net.conf`.
    Save,
}

/// Reads one of `net`'s changes: `dhcp IFACE`, `static IFACE ADDR/N [gateway G] [dns D...]`,
/// `up IFACE`, `down IFACE`, `renew IFACE`, `save`.
///
/// # Errors
///
/// A usage error: what is wrong with `words`, for the person.
pub fn parse_change(words: &[&str]) -> Result<Change, String> {
    let (&command, rest) = words.split_first().ok_or("missing command")?;
    let on_iface = |make: fn(String) -> Change| match rest {
        [iface] => parse_iface(iface).map(make),
        [] => Err(format!("{command}: missing interface")),
        _ => Err(format!("{command}: only an interface goes after it")),
    };
    match command {
        "dhcp" => on_iface(|iface| Change::Configure {
            iface,
            setting: Setting::Dhcp,
        }),
        "up" => on_iface(|iface| Change::Configure {
            iface,
            setting: Setting::Up,
        }),
        "down" => on_iface(|iface| Change::Configure {
            iface,
            setting: Setting::Down,
        }),
        "renew" => on_iface(|iface| Change::Renew { iface }),
        "static" => match rest {
            [iface, addr, more @ ..] => Ok(Change::Configure {
                iface: parse_iface(iface)?,
                setting: parse_static(addr, more)?,
            }),
            _ => Err("static: expected IFACE ADDR/N".into()),
        },
        "save" if rest.is_empty() => Ok(Change::Save),
        "save" => Err("save: nothing goes after it".into()),
        _ => Err(format!("unknown command: {command}")),
    }
}

/// `ADDR/N`, then `[gateway G] [dns D...]` in that order, as in `/etc/net.conf`.
fn parse_static(cidr: &str, more: &[&str]) -> Result<Setting, String> {
    let (addr, prefix) = parse_cidr(cidr)?;
    let (gateway, more) = match more {
        ["gateway", gateway, more @ ..] => (Some(parse_addr(gateway)?), more),
        ["gateway"] => return Err("gateway: missing address".into()),
        _ => (None, more),
    };
    let dns = match more {
        [] => Vec::new(),
        ["dns"] => return Err("dns: missing address".into()),
        ["dns", servers @ ..] if servers.len() > MAX_DNS => {
            return Err(format!("dns: at most {MAX_DNS} servers"));
        }
        ["dns", servers @ ..] => servers
            .iter()
            .map(|d| parse_dns_server(d))
            .collect::<Result<_, _>>()?,
        [word, ..] => {
            return Err(format!(
                "{word}: expected gateway G, then dns D..., after the address"
            ));
        }
    };
    Ok(Setting::Static {
        addr,
        prefix,
        gateway,
        dns,
    })
}

/// What an `ifconfig` command line asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ifconfig {
    /// Every interface (`ifconfig`, `ifconfig -a`).
    ShowAll,
    /// One interface.
    Show(String),
    /// `up`, `down` or `dhcp`.
    Change(Change),
    /// A fixed address, the gateway and the DNS servers kept.
    Inet {
        iface: String,
        addr: Ipv4,
        prefix: u8,
    },
}

/// Reads `ifconfig`'s command line: nothing or `-a`, `IFACE`, or `IFACE` and one of
/// `inet ADDR/N`, `inet ADDR netmask MASK`, `up`, `down`, `dhcp`.
///
/// # Errors
///
/// A usage error: what is wrong with it, for the person.
pub fn parse_ifconfig(args: &sumi_args::Parsed) -> Result<Ifconfig, String> {
    let words: Vec<&str> = args.operands.iter().map(String::as_str).collect();
    let (name, command, rest) = match words.as_slice() {
        [] => return Ok(Ifconfig::ShowAll),
        _ if args.has("a") => return Err("-a goes alone".into()),
        [LO] => return Ok(Ifconfig::Show(LO.into())),
        [name] => return parse_iface(name).map(Ifconfig::Show),
        [name, command, rest @ ..] => (name, *command, rest),
    };
    let iface = parse_iface(name)?;
    let setting = match command {
        "inet" => {
            let (addr, prefix) = parse_inet(rest)?;
            return Ok(Ifconfig::Inet {
                iface,
                addr,
                prefix,
            });
        }
        "up" => Setting::Up,
        "down" => Setting::Down,
        "dhcp" => Setting::Dhcp,
        _ => return Err(format!("{command}: not something ifconfig can do here")),
    };
    if !rest.is_empty() {
        return Err(format!("{command}: nothing goes after it"));
    }
    Ok(Ifconfig::Change(Change::Configure { iface, setting }))
}

/// What goes after `inet`: `ADDR/N` or `ADDR netmask MASK`. An address alone is refused: old
/// systems guessed its network's size from its class.
fn parse_inet(words: &[&str]) -> Result<(Ipv4, u8), String> {
    match words {
        [cidr] if cidr.contains('/') => parse_cidr(cidr),
        [addr, "netmask", mask] if !addr.contains('/') => {
            Ok((parse_addr(addr)?, parse_netmask(mask)?))
        }
        _ => Err("inet: expected ADDR/N or ADDR netmask MASK".into()),
    }
}

// Showing.

fn addr_text(addr: Ipv4) -> String {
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
fn iface_line(iface: &Iface, width: usize) -> String {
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
fn in_order(status: &StatusReply) -> (Vec<&Iface>, usize) {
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
fn settings_line(file: &FileState) -> String {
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
fn netmask(prefix: u8) -> u32 {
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

// Making a change.

/// Why an interface that could be there is not.
const NO_DEVICE: &str = "no network device, or it is still starting";

/// What [`NetOps::look_again`] waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Awaited {
    /// A `netd` that starts again.
    Restart,
    /// An address from DHCP.
    Lease,
}

/// What making a change asks of `privd` and `netd`: [`Client`] on Sumi, a fake in the tests.
/// Every error is the line for the person, without the tool's name.
pub trait NetOps {
    /// Every interface's settings, as they are now.
    ///
    /// # Errors
    ///
    /// Why they could not be read.
    fn status(&mut self) -> Result<StatusReply, String>;

    /// Asks for the grant that allows changing `iface` (the person may have to approve it).
    ///
    /// # Errors
    ///
    /// Why there is none: refused, cancelled, or it could not be asked for.
    fn grant(&mut self, iface: &str) -> Result<(), String>;

    /// Sends `change` on the grant.
    ///
    /// # Errors
    ///
    /// Why it was refused, or that no answer came.
    fn send(&mut self, change: &Change) -> Result<(), String>;

    /// Waits a moment for `awaited`; false once that has taken too long.
    fn look_again(&mut self, _awaited: Awaited) -> bool {
        false
    }
}

/// Makes `change`: the grant, then the request. What to show for it once `netd` accepted it:
/// the interface's line and the `settings:` line.
///
/// # Errors
///
/// Why the change was not made, for the person. A refused grant sends no request.
pub fn make_change(change: &Change, ops: &mut impl NetOps) -> Result<String, String> {
    // No password is asked for a save that cannot work. (`netd` refuses it too.)
    if *change == Change::Save
        && let Ok(status) = ops.status()
        && let FileState::Refused { line } = status.file
    {
        return Err(match line {
            0 => "/etc/net.conf could not be read at boot; fix the file first".into(),
            _ => format!("/etc/net.conf was refused at boot (line {line}); fix the file first"),
        });
    }
    let iface = match change {
        Change::Configure { iface, .. } | Change::Renew { iface } => iface,
        Change::Save => SAVE_GRANT,
    };
    ops.grant(iface)?;
    ops.send(change)?;
    Ok(match settled_status(change, ops) {
        Ok(status) => show_changed(change, iface, &status),
        // Accepted is not undone by a status that cannot be read.
        Err(why) => {
            format!("accepted, but the settings cannot be shown yet: {why}; run net to see them\n")
        }
    })
}

/// The status after `change` was accepted, once it shows what the change did or
/// [`NetOps::look_again`] gives up. The change was made either way.
fn settled_status(change: &Change, ops: &mut impl NetOps) -> Result<StatusReply, String> {
    loop {
        let status = ops.status();
        match still_awaited(change, &status) {
            Some(awaited) if ops.look_again(awaited) => {}
            _ => return status,
        }
    }
}

/// What has to happen before `status` shows what `change` did; `None` if it does. `netd` answers
/// before two things are done: one that has no device answers `up` and then starts again to get
/// it, so for a while there is no status or no interface that is up; and `dhcp`, `renew` and
/// `up` are answered before a lease comes (a renew drops the old one first).
fn still_awaited(change: &Change, status: &Result<StatusReply, String>) -> Option<Awaited> {
    let Ok(status) = status else {
        return Some(Awaited::Restart);
    };
    let (iface, brings_up) = match change {
        Change::Configure {
            iface,
            setting: Setting::Up,
        } => (iface, true),
        Change::Configure {
            iface,
            setting: Setting::Dhcp,
        }
        | Change::Renew { iface } => (iface, false),
        _ => return None,
    };
    match status.interfaces.iter().find(|i| i.name == *iface && i.up) {
        Some(i) => i.addr.is_none().then_some(Awaited::Lease),
        None => brings_up.then_some(Awaited::Restart),
    }
}

/// The line of `iface` and the `settings:` line.
fn show_changed(change: &Change, iface: &str, status: &StatusReply) -> String {
    let line = match status.interfaces.iter().find(|i| i.name == iface) {
        Some(i) => iface_line(i, iface.len()),
        // A save names no interface, so none is missed.
        None if *change == Change::Save => String::new(),
        None => format!("{iface}  not there: {NO_DEVICE}\n"),
    };
    line + &settings_line(&status.file)
}

/// Ends `tool`: `shown` goes on `out`, or `tool: <why>` on standard error. The exit status: 0
/// done, 1 not.
pub fn finish(tool: &str, shown: Result<String, String>, out: &mut impl Write) -> i32 {
    let written = shown.and_then(|text| {
        out.write_all(text.as_bytes())
            .map_err(|e| format!("standard output: {}", crate::reason(&e)))
    });
    match written {
        Ok(()) => 0,
        Err(why) => {
            eprintln!("{tool}: {why}");
            1
        }
    }
}

/// `net`'s change: [`make_change`] and [`finish`].
pub fn run_change(change: &Change, ops: &mut impl NetOps, out: &mut impl Write) -> i32 {
    finish("net", make_change(change, ops), out)
}

/// What `ifconfig` shows for `asked`: the interfaces, or a change made as `net` makes it.
///
/// # Errors
///
/// Why it could not be shown or was not made, for the person.
pub fn run_ifconfig(asked: &Ifconfig, ops: &mut impl NetOps) -> Result<String, String> {
    match asked {
        Ifconfig::ShowAll => {
            let status = ops.status()?;
            Ok(in_order(&status).0.into_iter().map(show_ifconfig).collect())
        }
        Ifconfig::Show(name) => find_iface(&ops.status()?, name).map(show_ifconfig),
        Ifconfig::Change(change) => make_change(change, ops),
        Ifconfig::Inet {
            iface,
            addr,
            prefix,
        } => {
            let change = readdress(find_iface(&ops.status()?, iface)?, *addr, *prefix)?;
            make_change(&change, ops)
        }
    }
}

fn find_iface<'a>(status: &'a StatusReply, name: &str) -> Result<&'a Iface, String> {
    let found = status.interfaces.iter().find(|i| i.name == name);
    found.ok_or_else(|| format!("no interface {name}: {NO_DEVICE}"))
}

/// The change that gives `iface` the fixed address `addr`/`prefix` and keeps the gateway and the
/// DNS servers it has now (plan decision 7).
///
/// # Errors
///
/// Why they cannot be kept, for the person: `netd` shows none of an interface that is down, and
/// it would take a gateway outside the new network but never hear it answer (its ARP drops a
/// sender that is not on the interface's own network).
fn readdress(iface: &Iface, addr: Ipv4, prefix: u8) -> Result<Change, String> {
    let name = &iface.name;
    if !iface.up {
        return Err(format!(
            "{name} is down; bring it up first or use net static"
        ));
    }
    if let Some(gateway) = iface.gateway {
        let network = |a: Ipv4| u32::from_be_bytes(a) & netmask(prefix);
        if gateway == addr || network(gateway) != network(addr) {
            let cidr = format!("{}/{prefix}", addr_text(addr));
            return Err(format!(
                "{name}'s gateway {} cannot be reached from {cidr}; use net static {name} \
                 {cidr} [gateway G] [dns D...]",
                addr_text(gateway)
            ));
        }
    }
    Ok(Change::Configure {
        iface: name.clone(),
        setting: Setting::Static {
            addr,
            prefix,
            gateway: iface.gateway,
            dns: iface.dns.clone(),
        },
    })
}

/// Why `privd` gave no grant for `what` (the action as the admin box words it), for the person;
/// `None` for a status there are no words for. `UNAVAILABLE` is what `privd` answers when it
/// cannot reach `netd`, for a change's grant and for the list of sockets.
#[cfg(any(test, target_os = "sumi"))]
fn grant_refusal(status: sumi_proto::Status, what: &str) -> Option<String> {
    use sumi_proto::{BUSY, CANCELLED, Status, UNAVAILABLE, from_error};
    const ACCESS_DENIED: Status = from_error(sumi_abi::Error::AccessDenied);
    Some(match status {
        ACCESS_DENIED => format!("not allowed: {what}"),
        CANCELLED => "cancelled".into(),
        BUSY => "privd is busy; try again".into(),
        UNAVAILABLE => "privd is not available, or it cannot reach the network service".into(),
        _ => return None,
    })
}

/// Why `netd` did not make `change`, for the person: its own reason when it gave one.
#[cfg(any(test, target_os = "sumi"))]
fn refusal(change: &Change, e: &sumi_net::NetError) -> String {
    use sumi_net::NetError;
    match (e, change) {
        (NetError::Declined(why), Change::Save) => format!("/etc/net.conf was not saved: {why}"),
        (NetError::Declined(why), _) => why.clone(),
        (NetError::AccessDenied, _) => "not allowed".into(),
        (NetError::NotFound, Change::Configure { iface, .. } | Change::Renew { iface }) => {
            format!("no interface {iface}")
        }
        (NetError::Invalid, Change::Renew { iface }) => {
            format!("{iface} has no lease to renew: it is down or has a fixed address")
        }
        (NetError::Invalid, Change::Configure { .. }) => {
            "the network service refused this setting".into()
        }
        // The request may have been carried out before the answer was lost.
        (NetError::Reset | NetError::Deadline, _) => format!(
            "{}; run net to see whether the change was made",
            no_answer(e)
        ),
        _ => no_answer(e),
    }
}

/// Why `netd` gave no usable answer, for the person.
#[cfg(any(test, target_os = "sumi"))]
fn no_answer(e: &sumi_net::NetError) -> String {
    use sumi_net::NetError;
    match e {
        NetError::Reset => "the network service went away before it answered".into(),
        NetError::Deadline => "the network service did not answer in time".into(),
        NetError::Unreachable => "the network service is not available".into(),
        NetError::NoMemory => "out of memory".into(),
        NetError::Busy => "the network service is busy".into(),
        other => format!("the network service: {other:?}"),
    }
}

/// Talking to `privd` and `netd`.
#[cfg(target_os = "sumi")]
mod client {
    use std::thread::sleep;
    use std::time::{Duration, Instant};

    use sumi_abi::{SIG_PEER_CLOSED, SIG_READABLE};
    use sumi_net::{ConfigureGrant, GrantList, Kernel, Net, SocketList, StatusReply, Sys};
    use sumi_proto::privilege::{NET_CONFIGURE, NET_SOCKETS};
    use sumi_proto::{NOT_FOUND, UNAVAILABLE};
    use sumi_rt::supervise::{KEEP_WAIT_NS, StatusName};
    use sumi_rt::{Error, Handle, deadline_after, handle_close, ns, privilege};

    use super::{Awaited, Change, NetOps, grant_refusal, no_answer, refusal};

    const SECOND: u64 = 1_000_000_000;
    /// How long `netd` may take to answer.
    const CALL_NS: u64 = 5 * SECOND;
    /// How long a grant may take: the person answers the admin box meanwhile.
    const GRANT_NS: u64 = 300 * SECOND;
    /// How long a `netd` that starts again may take until its status shows the change: with no
    /// network card `init` waits `KEEP_WAIT_NS` (5 s) for `/dev/net0` before it starts `netd`
    /// without it, after a backoff.
    const RESTART: Duration = Duration::from_nanos(KEEP_WAIT_NS + 3 * SECOND);
    /// How long an address from DHCP may take. Short: a network without a DHCP server never
    /// gives one, and the change is made either way.
    const LEASE: Duration = Duration::from_secs(3);
    /// How long to wait between two looks.
    const PAUSE: Duration = Duration::from_millis(200);

    /// `privd` and `netd`, through the program's view.
    pub struct Client {
        view: Handle,
        /// The grant [`NetOps::grant`] got.
        grant: Option<ConfigureGrant<Sys>>,
        /// When [`NetOps::look_again`] gives up on each [`Awaited`], from its first call for it.
        restart_until: Option<Instant>,
        lease_until: Option<Instant>,
    }

    impl Client {
        /// # Errors
        ///
        /// The program has no namespace.
        pub fn new() -> Result<Client, String> {
            Ok(Client {
                view: ns::root().ok_or("no namespace")?,
                grant: None,
                restart_until: None,
                lease_until: None,
            })
        }

        /// A new connection to `/svc/net`: one made before `netd` started again is dead.
        fn netd(&self) -> Result<Net<Sys>, String> {
            Net::open(Sys, self.view, deadline_after(CALL_NS)).map_err(|status| match status {
                NOT_FOUND => "no /svc/net here".into(),
                UNAVAILABLE => "the network service is not running, or still starting".into(),
                other => format!("/svc/net: {}", StatusName(other)),
            })
        }

        /// The sockets of this program's app.
        ///
        /// # Errors
        ///
        /// Why they could not be listed, for the person.
        pub fn sockets(&self) -> Result<SocketList, String> {
            self.netd()?
                .sockets(deadline_after(CALL_NS))
                .map_err(|e| no_answer(&e))
        }

        /// The listen grants of this program's app.
        ///
        /// # Errors
        ///
        /// Why they could not be listed, for the person.
        pub fn grants(&self) -> Result<GrantList, String> {
            self.netd()?
                .grants(deadline_after(CALL_NS))
                .map_err(|e| no_answer(&e))
        }

        /// Every app's sockets: the snapshot `privd` answers `net.sockets` with.
        ///
        /// # Errors
        ///
        /// Why there is none, for the person: refused, cancelled, or it could not be read.
        pub fn every_socket(&self) -> Result<SocketList, String> {
            let what = "list every program's network connections";
            let snapshot = self.ask_privd(NET_SOCKETS, "", what)?;
            let list = read_snapshot(snapshot);
            let _ = handle_close(snapshot);
            list
        }

        /// The grant of `action` on `target`; `what` is the action as the admin box words it.
        fn ask_privd(&self, action: &str, target: &str, what: &str) -> Result<Handle, String> {
            privilege::request(self.view, action, target, deadline_after(GRANT_NS)).map_err(
                |status| {
                    grant_refusal(status, what)
                        .unwrap_or_else(|| format!("privd: {}", StatusName(status)))
                },
            )
        }
    }

    /// The one `SocketList` on `snapshot`. `privd` wrote it before it answered and keeps its end
    /// open until ours closes, so nothing after it is waited for.
    fn read_snapshot(snapshot: Handle) -> Result<SocketList, String> {
        let deadline = deadline_after(CALL_NS);
        loop {
            match Sys.channel_read(snapshot) {
                Ok(message) => {
                    for h in message.handles {
                        Sys.close(h);
                    }
                    return SocketList::decode(&message.bytes)
                        .map_err(|s| format!("privd: {}", StatusName(s)));
                }
                Err(Error::ShouldWait) => {
                    Sys.wait_one(snapshot, SIG_READABLE | SIG_PEER_CLOSED, deadline)
                        .map_err(|e| format!("privd: {e:?}"))?;
                }
                Err(Error::PeerClosed) => return Err("privd: the list never came".into()),
                Err(e) => return Err(format!("privd: {e:?}")),
            }
        }
    }

    impl NetOps for Client {
        fn status(&mut self) -> Result<StatusReply, String> {
            self.netd()?
                .status(deadline_after(CALL_NS))
                .map_err(|e| no_answer(&e))
        }

        fn grant(&mut self, iface: &str) -> Result<(), String> {
            let what = format!("change the network settings of {iface}");
            let grant = self.ask_privd(NET_CONFIGURE, iface, &what)?;
            self.grant = Some(ConfigureGrant::from_handle(Sys, grant));
            Ok(())
        }

        fn send(&mut self, change: &Change) -> Result<(), String> {
            let grant = self.grant.as_ref().ok_or("no grant to send it on")?;
            let deadline = deadline_after(CALL_NS);
            match change {
                Change::Configure { iface, setting } => {
                    grant.configure(iface, setting.clone(), deadline)
                }
                Change::Renew { iface } => grant.renew(iface, deadline),
                Change::Save => grant.save(deadline),
            }
            .map_err(|e| refusal(change, &e))
        }

        fn look_again(&mut self, awaited: Awaited) -> bool {
            let (until, wait) = match awaited {
                Awaited::Restart => (&mut self.restart_until, RESTART),
                Awaited::Lease => (&mut self.lease_until, LEASE),
            };
            let until = *until.get_or_insert_with(|| Instant::now() + wait);
            if Instant::now() >= until {
                return false;
            }
            sleep(PAUSE);
            true
        }
    }

    impl Drop for Client {
        fn drop(&mut self) {
            let _ = handle_close(self.view);
        }
    }
}

#[cfg(test)]
mod tests {
    use sumi_net::NetError;

    use super::*;

    const DNS: Ipv4 = [10, 0, 2, 3];
    const GATEWAY: Ipv4 = [10, 0, 2, 2];

    /// `lo` as `netd` gives it (first in its list, with a made-up Ethernet address).
    fn lo() -> Iface {
        Iface {
            name: "lo".into(),
            mac: [2, 0, 0, 0, 0, 1],
            up: true,
            addr: Some(([127, 0, 0, 1], 8)),
            gateway: None,
            dns: Vec::new(),
            dhcp: false,
            lease_s: 0,
            rx_frames: 0,
            tx_frames: 0,
            rx_dropped: 0,
            driver_restarts: 0,
        }
    }

    fn net0() -> Iface {
        Iface {
            name: "net0".into(),
            mac: [0x52, 0x54, 0, 0x12, 0x34, 0x56],
            addr: Some(([10, 0, 2, 15], 24)),
            gateway: Some(GATEWAY),
            dns: vec![DNS],
            dhcp: true,
            lease_s: 86400,
            rx_frames: 120,
            tx_frames: 98,
            ..lo()
        }
    }

    /// `net0` taken down, as `netd` shows it: nothing applied.
    fn net0_down() -> Iface {
        Iface {
            up: false,
            addr: None,
            gateway: None,
            dns: Vec::new(),
            dhcp: false,
            lease_s: 0,
            ..net0()
        }
    }

    fn status(interfaces: Vec<Iface>, file: FileState) -> StatusReply {
        StatusReply {
            interfaces,
            file,
            answer_ping: true,
        }
    }

    fn up(iface: &str) -> Change {
        Change::Configure {
            iface: iface.into(),
            setting: Setting::Up,
        }
    }

    /// Review Focus 4: input that looks right and is not is refused with the reason.
    #[test]
    fn addresses_are_checked_before_sending() {
        assert_eq!(parse_cidr("10.0.2.15/24"), Ok(([10, 0, 2, 15], 24)));
        assert_eq!(parse_cidr("10.0.2.15/0"), Ok(([10, 0, 2, 15], 0)));
        assert_eq!(parse_cidr("10.0.2.15/32"), Ok(([10, 0, 2, 15], 32)));
        assert_eq!(parse_addr("10.0.2.2"), Ok(GATEWAY));
        for (text, why) in [
            ("10.0.2.300/24", "10.0.2.300: 300 is more than 255"),
            ("10.0.2.15/33", "10.0.2.15/33: 33 is more than 32"),
            ("10.0.2.15/024", "10.0.2.15/024: 024 has a leading zero"),
            ("10.0.2.15/+4", "10.0.2.15/+4: \"+4\" is not a number"),
            ("10.0.2.15/", "10.0.2.15/: \"\" is not a number"),
            (
                "10.0.2.15",
                "10.0.2.15: expected ADDR/N, as in 10.0.2.15/24",
            ),
            ("010.0.2.15/24", "010.0.2.15: 010 has a leading zero"),
            ("0.0.0.0/24", "0.0.0.0: not an address a machine can have"),
        ] {
            assert_eq!(parse_cidr(text), Err(why.into()), "{text}");
        }
        for text in [
            "",
            "10.0.2",
            "10.0.2.15.1",
            "10..2.15",
            "10.0.2.x",
            " 10.0.2.2",
            "0.0.0.0",
            "0.1.2.3",
            "127.0.0.1",
            "224.0.0.1",
            "255.255.255.255",
        ] {
            assert!(parse_addr(text).is_err(), "{text:?}");
        }

        for (mask, prefix) in [
            ("255.255.255.0", 24),
            ("255.255.255.255", 32),
            ("255.240.0.0", 12),
            ("0.0.0.0", 0),
        ] {
            assert_eq!(parse_netmask(mask), Ok(prefix), "{mask}");
        }
        assert_eq!(
            parse_netmask("255.0.255.0"),
            Err("255.0.255.0: not a netmask: its one bits must come first".into())
        );
        for mask in ["0.255.255.255", "255.255.255.256", "255.255.255.00", "24"] {
            assert!(parse_netmask(mask).is_err(), "{mask}");
        }

        // And so from a whole command line: nothing to send comes of it.
        for words in [
            &["static", "net0", "10.0.2.300/24"][..],
            &["static", "net0", "10.0.2.15/24", "gateway", "127.0.0.1"],
            &["static", "net0", "10.0.2.15/24", "dns", "0.0.0.0"],
        ] {
            assert!(parse_change(words).is_err(), "{words:?}");
        }
    }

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
    fn parse_change_matches_the_spec() {
        let configure = |setting| {
            Ok(Change::Configure {
                iface: "net0".into(),
                setting,
            })
        };
        let fixed = |gateway, dns: &[Ipv4]| Setting::Static {
            addr: [10, 0, 2, 15],
            prefix: 24,
            gateway,
            dns: dns.to_vec(),
        };
        let parse = |line: &str| parse_change(&line.split(' ').collect::<Vec<_>>());
        assert_eq!(parse("dhcp net0"), configure(Setting::Dhcp));
        assert_eq!(parse("up net0"), configure(Setting::Up));
        assert_eq!(parse("down net0"), configure(Setting::Down));
        assert_eq!(
            parse("renew net0"),
            Ok(Change::Renew {
                iface: "net0".into()
            })
        );
        assert_eq!(parse("save"), Ok(Change::Save));
        assert_eq!(
            parse("static net0 10.0.2.15/24 gateway 10.0.2.2 dns 10.0.2.3"),
            configure(fixed(Some(GATEWAY), &[DNS]))
        );
        assert_eq!(
            parse("static net0 10.0.2.15/24"),
            configure(fixed(None, &[]))
        );
        // A resolver on loopback is one `netd` takes.
        assert_eq!(
            parse("static net0 10.0.2.15/24 dns 10.0.2.3 127.0.0.1"),
            configure(fixed(None, &[DNS, [127, 0, 0, 1]]))
        );
        assert_eq!(
            parse("static net0 10.0.2.15/24 gateway 10.0.2.2 dns 10.0.2.3 1.1.1.1 8.8.8.8"),
            configure(fixed(Some(GATEWAY), &[DNS, [1, 1, 1, 1], [8, 8, 8, 8]]))
        );
        assert_eq!(
            parse("static net0 10.0.2.15/24 dns 1.1.1.1 1.1.1.2 1.1.1.3 1.1.1.4"),
            Err("dns: at most 3 servers".into())
        );

        assert_eq!(parse("frob net0"), Err("unknown command: frob".into()));
        assert_eq!(parse("up lo"), Err("lo: its settings are fixed".into()));
        assert_eq!(
            parse("up eth0"),
            Err("eth0: not an interface name, as net0 is".into())
        );
        for wrong in [
            "dhcp",
            "up",
            "up net",
            "up net0 net1",
            "down net0 now",
            "renew",
            "save net0",
            "static",
            "static net0",
            "static net0 10.0.2.15/24 gateway",
            "static net0 10.0.2.15/24 dns",
            "static net0 10.0.2.15/24 gateway 10.0.2.2 gateway 10.0.2.2",
            "static net0 10.0.2.15/24 dns 10.0.2.3 gateway 10.0.2.2",
            "static net0 10.0.2.15/24 via 10.0.2.2",
            "DHCP net0",
        ] {
            assert!(parse(wrong).is_err(), "{wrong}");
        }
        assert!(parse_change(&[]).is_err());
    }

    /// Each tool's help lists the commands it takes, and no others.
    #[test]
    fn help_lists_exactly_the_commands() {
        let first = |spec: &sumi_args::Spec| -> Vec<&str> {
            let usages = spec.commands.iter().map(|(usage, _)| usage);
            usages.map(|u| u.split(' ').next().unwrap()).collect()
        };
        assert_eq!(
            first(&crate::specs::IFCONFIG),
            ["inet", "inet", "up", "down", "dhcp"]
        );
        assert_eq!(
            first(&crate::specs::NET),
            [
                "if", "route", "dns", "sockets", "grants", "dhcp", "static", "up", "down", "renew",
                "save"
            ]
        );
    }

    /// `netd` and `privd` as the tests want them: what each call answers, and the calls made.
    #[derive(Default)]
    struct Fake {
        refuse_grant: Option<&'static str>,
        refuse_change: Option<&'static str>,
        /// What each look at the status answers, in turn; the last again and again.
        looks: Vec<Result<StatusReply, String>>,
        /// How many times it can be waited for, for `netd` and for a lease.
        patience: u32,
        lease_patience: u32,
        /// What was waited for, each time it could be.
        waits: Vec<Awaited>,
        calls: Vec<String>,
    }

    impl NetOps for Fake {
        fn status(&mut self) -> Result<StatusReply, String> {
            self.calls.push("status".into());
            if self.looks.len() > 1 {
                self.looks.remove(0)
            } else {
                self.looks[0].clone()
            }
        }

        fn grant(&mut self, iface: &str) -> Result<(), String> {
            self.calls.push(format!("grant {iface}"));
            self.refuse_grant.map_or(Ok(()), |why| Err(why.into()))
        }

        fn send(&mut self, change: &Change) -> Result<(), String> {
            self.calls.push(format!("send {change:?}"));
            self.refuse_change.map_or(Ok(()), |why| Err(why.into()))
        }

        fn look_again(&mut self, awaited: Awaited) -> bool {
            let left = match awaited {
                Awaited::Restart => &mut self.patience,
                Awaited::Lease => &mut self.lease_patience,
            };
            if *left == 0 {
                return false;
            }
            *left -= 1;
            self.waits.push(awaited);
            true
        }
    }

    fn run(change: &Change, fake: &mut Fake) -> (i32, String) {
        let mut out = Vec::new();
        let code = run_change(change, fake, &mut out);
        (code, String::from_utf8(out).unwrap())
    }

    /// Review Focus 1: a change refused halfway says why, exits 1 and changes nothing.
    #[test]
    fn refused_grant_changes_nothing() {
        let why = "not allowed: change the network settings of net0";
        let mut fake = Fake {
            refuse_grant: Some(why),
            looks: vec![Ok(status(vec![lo(), net0()], FileState::Same))],
            ..Fake::default()
        };
        assert_eq!(run(&up("net0"), &mut fake), (1, String::new()));
        assert_eq!(fake.calls, ["grant net0"]);
        assert_eq!(make_change(&up("net0"), &mut fake), Err(why.into()));

        // `netd` refuses after the grant: its reason is what the person reads.
        let why = "net0 is down in /etc/net.conf; net save, then net up again";
        let mut fake = Fake {
            refuse_change: Some(why),
            looks: vec![Ok(status(vec![lo()], FileState::Same))],
            ..Fake::default()
        };
        assert_eq!(run(&up("net0"), &mut fake), (1, String::new()));
        assert_eq!(make_change(&up("net0"), &mut fake), Err(why.into()));
    }

    #[test]
    fn change_prints_the_settings_line() {
        let mut fake = Fake {
            looks: vec![Ok(status(vec![lo(), net0_down()], FileState::Differs))],
            ..Fake::default()
        };
        let down = Change::Configure {
            iface: "net0".into(),
            setting: Setting::Down,
        };
        assert_eq!(
            run(&down, &mut fake),
            (
                0,
                "net0  down  52:54:00:12:34:56\n\
                 settings: changed since boot; net save keeps them\n"
                    .into()
            )
        );
        assert_eq!(fake.calls.len(), 3, "{:?}", fake.calls);
        assert_eq!(fake.calls[0], "grant net0");

        // `save` asks for the same grant.
        let mut fake = Fake {
            looks: vec![Ok(status(vec![lo(), net0()], FileState::Same))],
            ..Fake::default()
        };
        let (code, text) = run(&Change::Save, &mut fake);
        assert_eq!(code, 0);
        assert!(
            text.ends_with("\nsettings: same as /etc/net.conf\n"),
            "{text}"
        );
        assert!(
            fake.calls.contains(&"grant net0".into()),
            "{:?}",
            fake.calls
        );
    }

    /// `net save` cannot work while the file was refused at boot: no password is asked for.
    #[test]
    fn save_of_a_refused_file_asks_for_nothing() {
        let mut fake = Fake {
            looks: vec![Ok(status(vec![lo()], FileState::Refused { line: 3 }))],
            ..Fake::default()
        };
        assert_eq!(
            make_change(&Change::Save, &mut fake),
            Err("/etc/net.conf was refused at boot (line 3); fix the file first".into())
        );
        assert_eq!(fake.calls, ["status"]);
        // Not knowing is no refusal: `netd` decides.
        let mut fake = Fake {
            looks: vec![Err("no answer".into())],
            ..Fake::default()
        };
        assert_eq!(run(&Change::Save, &mut fake).0, 0);
    }

    /// `net up` on a `netd` without its device: it answers `OK` and starts again, so the first
    /// looks fail or show no `net0` yet.
    #[test]
    fn up_waits_for_netd_to_start_again() {
        let gone = || Err("the network service is starting".to_string());
        let mut fake = Fake {
            looks: vec![
                Ok(status(vec![lo()], FileState::Same)),
                gone(),
                Ok(status(vec![lo(), net0()], FileState::Same)),
            ],
            patience: 5,
            ..Fake::default()
        };
        assert_eq!(
            run(&up("net0"), &mut fake),
            (
                0,
                "net0  up  52:54:00:12:34:56  10.0.2.15/24  dhcp, lease 86400 s\n\
                 settings: same as /etc/net.conf\n"
                    .into()
            )
        );

        // It never comes back in time: the change was taken, and that is what is said.
        let mut fake = Fake {
            looks: vec![gone()],
            patience: 5,
            ..Fake::default()
        };
        assert_eq!(
            run(&up("net0"), &mut fake),
            (
                0,
                "accepted, but the settings cannot be shown yet: the network service is \
                 starting; run net to see them\n"
                    .into()
            )
        );
        // It is back, still with no device.
        let mut fake = Fake {
            looks: vec![Ok(status(vec![lo()], FileState::Same))],
            patience: 5,
            ..Fake::default()
        };
        assert_eq!(
            run(&up("net0"), &mut fake),
            (
                0,
                "net0  not there: no network device, or it is still starting\n\
                 settings: same as /etc/net.conf\n"
                    .into()
            )
        );
    }

    /// `netd` takes `dhcp`, `renew` and `up` before a lease comes (a renew drops the old one
    /// first): the tool waits a moment for the address, and says so if none came.
    #[test]
    fn dhcp_renew_and_up_wait_for_an_address() {
        let on_net0 = |setting| Change::Configure {
            iface: "net0".into(),
            setting,
        };
        let renew = Change::Renew {
            iface: "net0".into(),
        };
        let waiting = || {
            let net0 = Iface {
                up: true,
                ..net0_down()
            };
            Ok(status(vec![lo(), net0], FileState::Same))
        };
        let leased = || Ok(status(vec![lo(), net0()], FileState::Same));
        for change in [&on_net0(Setting::Dhcp), &renew, &up("net0")] {
            let mut fake = Fake {
                looks: vec![waiting(), waiting(), leased()],
                lease_patience: 5,
                ..Fake::default()
            };
            let (code, text) = run(change, &mut fake);
            assert_eq!(code, 0);
            assert!(text.contains("  10.0.2.15/24  dhcp, lease"), "{text}");
            assert_eq!(fake.waits, [Awaited::Lease; 2], "{change:?}");

            // No DHCP server: the change was made all the same.
            let mut fake = Fake {
                looks: vec![waiting()],
                lease_patience: 2,
                ..Fake::default()
            };
            assert_eq!(
                run(change, &mut fake),
                (
                    0,
                    "net0  up  52:54:00:12:34:56  no address yet, waiting for DHCP\n\
                     settings: same as /etc/net.conf\n"
                        .into()
                )
            );
        }

        // `netd` first starts again for its device, then asks for a lease: each has its wait.
        let mut fake = Fake {
            looks: vec![
                Ok(status(vec![lo()], FileState::Same)),
                Err("the network service is starting".into()),
                waiting(),
                leased(),
            ],
            patience: 2,
            lease_patience: 1,
            ..Fake::default()
        };
        assert!(run(&up("net0"), &mut fake).1.contains("  10.0.2.15/24  "));
        assert_eq!(
            fake.waits,
            [Awaited::Restart, Awaited::Restart, Awaited::Lease]
        );

        // Nothing is on its way: a down interface keeps its mark, a missing one stays missing.
        for interfaces in [vec![lo(), net0_down()], vec![lo()]] {
            let mut fake = Fake {
                looks: vec![Ok(status(interfaces, FileState::Differs))],
                patience: 5,
                lease_patience: 5,
                ..Fake::default()
            };
            assert_eq!(run(&on_net0(Setting::Dhcp), &mut fake).0, 0);
            assert_eq!(fake.waits, []);
        }
    }

    /// Why `privd` gave no grant. Its `UNAVAILABLE` most often means that it did not reach
    /// `netd`, so the words name the network service.
    #[test]
    fn grant_refusals_say_why() {
        use sumi_abi::Error;
        use sumi_proto::{BUSY, CANCELLED, IO, UNAVAILABLE, from_error};
        for what in [
            "change the network settings of net0",
            "list every program's network connections",
        ] {
            assert_eq!(
                grant_refusal(UNAVAILABLE, what),
                Some("privd is not available, or it cannot reach the network service".into())
            );
            assert_eq!(
                grant_refusal(from_error(Error::AccessDenied), what),
                Some(format!("not allowed: {what}"))
            );
            assert_eq!(grant_refusal(CANCELLED, what), Some("cancelled".into()));
            assert_eq!(
                grant_refusal(BUSY, what),
                Some("privd is busy; try again".into())
            );
            assert_eq!(grant_refusal(IO, what), None);
        }
    }

    /// `ifconfig` with this command line, as the tool reads it.
    fn ifconfig(line: &str) -> Result<Ifconfig, String> {
        let words = line.split_whitespace().map(str::to_owned);
        match crate::specs::IFCONFIG.parse(words) {
            Ok(args) => parse_ifconfig(&args),
            Err(sumi_args::Usage::Error(why)) => Err(why),
            Err(sumi_args::Usage::Help) => Err("help".into()),
        }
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

    #[test]
    fn ifconfig_parses_its_subset() {
        let on_net0 = |setting| {
            Ok(Ifconfig::Change(Change::Configure {
                iface: "net0".into(),
                setting,
            }))
        };
        let inet = |addr, prefix| {
            Ok(Ifconfig::Inet {
                iface: "net0".into(),
                addr,
                prefix,
            })
        };
        assert_eq!(ifconfig(""), Ok(Ifconfig::ShowAll));
        assert_eq!(ifconfig("-a"), Ok(Ifconfig::ShowAll));
        assert_eq!(ifconfig("net0"), Ok(Ifconfig::Show("net0".into())));
        assert_eq!(ifconfig("lo"), Ok(Ifconfig::Show("lo".into())));
        assert_eq!(ifconfig("net0 inet 10.0.0.5/24"), inet([10, 0, 0, 5], 24));
        assert_eq!(
            ifconfig("net0 inet 10.0.0.5 netmask 255.255.255.0"),
            inet([10, 0, 0, 5], 24)
        );
        assert_eq!(ifconfig("net0 up"), on_net0(Setting::Up));
        assert_eq!(ifconfig("net0 down"), on_net0(Setting::Down));
        assert_eq!(ifconfig("net0 dhcp"), on_net0(Setting::Dhcp));

        for (line, why) in [
            ("-l", "unknown option -l"),
            ("--all", "unknown option --all"),
            ("-a net0", "-a goes alone"),
            (
                "net0 alias 10.0.0.6/24",
                "alias: not something ifconfig can do here",
            ),
            ("net0 mtu 9000", "mtu: not something ifconfig can do here"),
            ("alias", "alias: not an interface name, as net0 is"),
            ("lo down", "lo: its settings are fixed"),
            ("net0 up now", "up: nothing goes after it"),
            // No prefix is guessed from the address, as old systems did.
            (
                "net0 inet 10.0.0.5",
                "inet: expected ADDR/N or ADDR netmask MASK",
            ),
            ("net0 inet", "inet: expected ADDR/N or ADDR netmask MASK"),
            (
                "net0 inet 10.0.0.5/24 netmask 255.255.255.0",
                "inet: expected ADDR/N or ADDR netmask MASK",
            ),
            (
                "net0 inet 10.0.0.5/24 broadcast 10.0.0.255",
                "inet: expected ADDR/N or ADDR netmask MASK",
            ),
            (
                "net0 inet 10.0.0.300/24",
                "10.0.0.300: 300 is more than 255",
            ),
            (
                "net0 inet 10.0.0.5 netmask 255.0.255.0",
                "255.0.255.0: not a netmask: its one bits must come first",
            ),
        ] {
            assert_eq!(ifconfig(line), Err(why.into()), "{line}");
        }
    }

    /// Plan decision 7: a new address alone does not drop the route and the DNS servers.
    #[test]
    fn inet_keeps_gateway_and_dns() {
        let mut fake = Fake {
            looks: vec![Ok(status(vec![lo(), net0()], FileState::Differs))],
            ..Fake::default()
        };
        let asked = ifconfig("net0 inet 10.0.2.20/24").unwrap();
        let text = run_ifconfig(&asked, &mut fake).unwrap();
        // What a change shows is `net`'s.
        assert!(text.starts_with("net0  up  "), "{text}");
        assert!(text.contains("\nsettings: changed since boot"), "{text}");
        let sent = Change::Configure {
            iface: "net0".into(),
            setting: Setting::Static {
                addr: [10, 0, 2, 20],
                prefix: 24,
                gateway: Some(GATEWAY),
                dns: vec![DNS],
            },
        };
        assert_eq!(
            fake.calls,
            [
                "status",
                "grant net0",
                format!("send {sent:?}").as_str(),
                "status"
            ]
        );
    }

    /// `netd` would take a gateway the new address cannot reach, and nothing outside the
    /// interface's own network would answer again: no password is asked for that.
    #[test]
    fn inet_away_from_the_gateway_is_refused() {
        for (line, cidr) in [
            ("net0 inet 192.168.1.5/24", "192.168.1.5/24"),
            (
                "net0 inet 10.0.2.20 netmask 255.255.255.255",
                "10.0.2.20/32",
            ),
            // The gateway's own address.
            ("net0 inet 10.0.2.2/24", "10.0.2.2/24"),
        ] {
            let mut fake = Fake {
                looks: vec![Ok(status(vec![lo(), net0()], FileState::Same))],
                ..Fake::default()
            };
            assert_eq!(
                run_ifconfig(&ifconfig(line).unwrap(), &mut fake),
                Err(format!(
                    "net0's gateway 10.0.2.2 cannot be reached from {cidr}; use net static \
                     net0 {cidr} [gateway G] [dns D...]"
                ))
            );
            assert_eq!(fake.calls, ["status"]);
        }

        // With no gateway to keep there is nothing to reach.
        let alone = Iface {
            gateway: None,
            ..net0()
        };
        let mut fake = Fake {
            looks: vec![Ok(status(vec![lo(), alone], FileState::Same))],
            ..Fake::default()
        };
        let asked = ifconfig("net0 inet 192.168.1.5/24").unwrap();
        assert!(run_ifconfig(&asked, &mut fake).is_ok());
        assert_eq!(fake.calls.len(), 4, "{:?}", fake.calls);
    }

    /// Plan decision 7: `Status` shows no gateway of a down interface, so none could be kept.
    #[test]
    fn inet_on_a_down_interface_is_refused() {
        let asked = ifconfig("net0 inet 10.0.2.20/24").unwrap();
        for (interfaces, why) in [
            (
                vec![lo(), net0_down()],
                "net0 is down; bring it up first or use net static",
            ),
            (
                vec![lo()],
                "no interface net0: no network device, or it is still starting",
            ),
        ] {
            let mut fake = Fake {
                looks: vec![Ok(status(interfaces, FileState::Same))],
                ..Fake::default()
            };
            assert_eq!(run_ifconfig(&asked, &mut fake), Err(why.into()));
            assert_eq!(fake.calls, ["status"]);
        }
    }

    #[test]
    fn ifconfig_shows_what_is_asked() {
        let mut fake = Fake {
            looks: vec![Ok(status(vec![lo(), net0()], FileState::Same))],
            ..Fake::default()
        };
        let every = show_ifconfig(&net0()) + &show_ifconfig(&lo());
        assert_eq!(run_ifconfig(&Ifconfig::ShowAll, &mut fake), Ok(every));
        for (name, shown) in [
            ("lo", Ok(show_ifconfig(&lo()))),
            (
                "net7",
                Err("no interface net7: no network device, or it is still starting".into()),
            ),
        ] {
            assert_eq!(run_ifconfig(&Ifconfig::Show(name.into()), &mut fake), shown);
        }
        // Looking asks for no grant.
        assert_eq!(fake.calls, ["status"; 3]);
    }

    /// `netd`'s own reason is kept; a bare status is said in words that fit the request.
    #[test]
    fn refusals_say_why() {
        let renew = Change::Renew {
            iface: "net0".into(),
        };
        let declined = |why: &str| NetError::Declined(why.into());
        for (change, e, line) in [
            (
                &up("net0"),
                declined("net0 is down in /etc/net.conf"),
                "net0 is down in /etc/net.conf",
            ),
            (
                &Change::Save,
                declined("read-only"),
                "/etc/net.conf was not saved: read-only",
            ),
            (
                &renew,
                NetError::Invalid,
                "net0 has no lease to renew: it is down or has a fixed address",
            ),
            (
                &up("net0"),
                NetError::Invalid,
                "the network service refused this setting",
            ),
            (&up("net7"), NetError::NotFound, "no interface net7"),
            (&up("net0"), NetError::AccessDenied, "not allowed"),
        ] {
            assert_eq!(refusal(change, &e), line);
        }
        // With no answer nobody knows whether the change was made, and it does not say.
        for e in [NetError::Reset, NetError::Deadline] {
            let line = refusal(&up("net0"), &e);
            assert!(
                line.ends_with("; run net to see whether the change was made"),
                "{line}"
            );
        }
    }
}
