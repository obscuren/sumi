//! What `net` and `ifconfig` share (phase 11 spec §5.6), in four parts that know nothing of each
//! other but their types:
//!
//! - **Reading** what the person typed: addresses ([`parse_addr`], [`parse_cidr`],
//!   [`parse_netmask`]) and `net`'s changes ([`parse_change`]). Everything wrong with an address
//!   is found here, with the reason, before `privd` or `netd` is asked anything. The rules are
//!   `netd`'s own (its `conf` module, for `/etc/net.conf`): four decimal numbers with no leading
//!   zero (some C libraries read `010` as octal), a prefix of 0 to 32, a machine's address
//!   outside 0/8, 127/8 and 224/3, a DNS server's also on loopback.
//! - **Showing** what `netd` answered (`show_…`): text, each line ended.
//! - **Making a change** ([`make_change`], [`run_change`]) over [`NetOps`]: the grant, the one
//!   request on it, then a look at the settings.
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

// Showing.

fn addr_text(addr: Ipv4) -> String {
    Ipv4Addr::from(addr).to_string()
}

fn endpoint_text((addr, port): (Ipv4, u16)) -> String {
    format!("{}:{port}", addr_text(addr))
}

/// One interface in a line, its name padded to `width`: its state, its Ethernet address, and
/// while it is up its address and where that came from. `lo` has only an address: the Ethernet
/// address `netd` gives it is made up.
fn iface_line(iface: &Iface, width: usize) -> String {
    let real = iface.name != LO;
    let mut line = format!("{:<width$}  ", iface.name);
    line += if iface.up { "up" } else { "down" };
    if real {
        let mac = iface.mac.map(|b| format!("{b:02x}")).join(":");
        line += &format!("  {mac}");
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
        None if iface.up => line += "  no address",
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

    /// Waits a moment for a `netd` that is starting again; false once that has taken too long.
    fn look_again(&mut self) -> bool {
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

/// The status after `change` was accepted. A `netd` that has no device answers `up` and then
/// starts again to get it, so for a while the status cannot be read or does not show the
/// interface up: this looks again until it does or [`NetOps::look_again`] gives up.
fn settled_status(change: &Change, ops: &mut impl NetOps) -> Result<StatusReply, String> {
    let settled = |status: &StatusReply| match change {
        Change::Configure {
            iface,
            setting: Setting::Up,
        } => status.interfaces.iter().any(|i| i.name == *iface && i.up),
        _ => true,
    };
    loop {
        let status = ops.status();
        if status.as_ref().is_ok_and(settled) || !ops.look_again() {
            return status;
        }
    }
}

/// The line of `iface` and the `settings:` line.
fn show_changed(change: &Change, iface: &str, status: &StatusReply) -> String {
    let line = match status.interfaces.iter().find(|i| i.name == iface) {
        Some(i) => iface_line(i, iface.len()),
        // A save names no interface, so none is missed.
        None if *change == Change::Save => String::new(),
        None => format!("{iface}  not there: no network device, or it is still starting\n"),
    };
    line + &settings_line(&status.file)
}

/// `net`'s change: [`make_change`], its text on `out` or `net: <why>` on standard error. The
/// exit status: 0 made, 1 not.
pub fn run_change(change: &Change, ops: &mut impl NetOps, out: &mut impl Write) -> i32 {
    let shown = make_change(change, ops).and_then(|text| {
        out.write_all(text.as_bytes())
            .map_err(|e| format!("standard output: {}", crate::reason(&e)))
    });
    match shown {
        Ok(()) => 0,
        Err(why) => {
            eprintln!("net: {why}");
            1
        }
    }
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
    use sumi_proto::{BUSY, CANCELLED, NOT_FOUND, Status, UNAVAILABLE, from_error};
    use sumi_rt::supervise::StatusName;
    use sumi_rt::{Error, Handle, deadline_after, handle_close, ns, privilege};

    use super::{Change, NetOps, no_answer, refusal};

    const SECOND: u64 = 1_000_000_000;
    /// How long `netd` may take to answer.
    const CALL_NS: u64 = 5 * SECOND;
    /// How long a grant may take: the person answers the admin box meanwhile.
    const GRANT_NS: u64 = 300 * SECOND;
    /// How long a `netd` that starts again may take until its status shows the change, and how
    /// long to wait between two looks.
    const RESTART: Duration = Duration::from_secs(5);
    const PAUSE: Duration = Duration::from_millis(200);

    /// `privd` and `netd`, through the program's view.
    pub struct Client {
        view: Handle,
        /// The grant [`NetOps::grant`] got.
        grant: Option<ConfigureGrant<Sys>>,
        /// When [`NetOps::look_again`] gives up, from its first call on.
        until: Option<Instant>,
    }

    impl Client {
        /// # Errors
        ///
        /// The program has no namespace.
        pub fn new() -> Result<Client, String> {
            Ok(Client {
                view: ns::root().ok_or("no namespace")?,
                grant: None,
                until: None,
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
            const ACCESS_DENIED: Status = from_error(Error::AccessDenied);
            privilege::request(self.view, action, target, deadline_after(GRANT_NS)).map_err(
                |status| match status {
                    ACCESS_DENIED => format!("not allowed: {what}"),
                    CANCELLED => "cancelled".into(),
                    BUSY => "privd is busy; try again".into(),
                    other => format!("privd: {}", StatusName(other)),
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

        fn look_again(&mut self) -> bool {
            let until = *self.until.get_or_insert_with(|| Instant::now() + RESTART);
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
            "net0  up  52:54:00:12:34:56  no address\n"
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

    /// The help lists the commands the tool takes, and no others.
    #[test]
    fn help_lists_exactly_the_commands() {
        let first: Vec<&str> = crate::specs::NET
            .commands
            .iter()
            .map(|(usage, _)| usage.split(' ').next().unwrap())
            .collect();
        assert_eq!(
            first,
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
        /// How many times it can be waited for.
        patience: u32,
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

        fn look_again(&mut self) -> bool {
            let more = self.patience > 0;
            self.patience = self.patience.saturating_sub(1);
            more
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
