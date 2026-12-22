//! `/etc/net.conf` (phase 11 spec §5.2): how each interface gets its address. One line per
//! interface, a `#` starting a comment:
//!
//! ```text
//! net0 = dhcp
//! net0 = static A.B.C.D/N [gateway G] [dns D …]
//! net0 = dhcp fallback static A.B.C.D/N [gateway G] [dns D …]
//! net0 = dhcp dns D … [fallback static A.B.C.D/N [gateway G] [dns D …]]
//! net0 = down static A.B.C.D/N …
//! answer_ping = no
//! ```
//!
//! `answer_ping = yes|no` (ruling R3, lowercase exactly, once, default `yes`) is the one key
//! that is no interface: whether `netd` answers an ICMP echo request (a ping) addressed to
//! the machine ([`NetConf::answer_ping`]). Any other value refuses the file.
//!
//! `dhcp dns D …` (milestone 3) takes the address, gateway and lease from DHCP and the DNS
//! servers from the line: while on DHCP the line's servers are used (from the moment the
//! setting applies, before a lease, and in place of any a lease offers); when the fallback
//! applies, the fallback's.
//!
//! The word `down` before the setting marks the interface down (`net down net0`, spec §5.6):
//! `netd` starts it with no address, no route and no DHCP. An interface is up unless marked.
//!
//! `dns` takes one to [`DNS_MAX`] addresses and ends the static part, so `gateway` comes
//! before it; after `dhcp` it ends at `fallback` or the line's end. An
//! interface's address and gateway must be a host's (not in 0/8, 127/8, multicast, reserved
//! or broadcast); a DNS server may also be on loopback. A gateway must also be another machine
//! on the interface's own network ([`gateway_on_network`]): `netd` could not reach any other,
//! so nothing beyond the network would answer. Each part of an address is decimal,
//! with no leading zero (`010.0.2.15` is refused, since some C libraries read `010` as octal;
//! a lone `0` is fine), and so is a prefix length (`/024` is refused, `/0` fine). A key is an
//! interface named
//! after its frame device (`net` and a number); `lo` is fixed and is no key. An unknown key, a
//! second line for one interface or anything else malformed is an error naming its line, and
//! the whole file is refused. With no file, or no line for `net0`, `net0` uses DHCP.
//!
//! `netd` reads the file only at its start and writes it only on `Save` (`net save`, ruling
//! R2; [`crate::configure`]): [`NetConf::text`] of the running settings, one line per
//! interface named, in this format, under a heading comment. Comments of the file it read
//! are not kept, so a hand-edited file keeps its comments until the next `net save`.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
#[cfg(target_os = "sumi")]
use std::os::sumi::fs::OpenOptionsExt;
#[cfg(not(target_os = "sumi"))]
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use crate::Ipv4;
use crate::iface::dotted;

/// The most DNS servers one interface names.
pub const DNS_MAX: usize = 3;
/// The longest interface name, in bytes.
pub const IFACE_NAME_MAX: usize = 15;

/// A fixed address and what goes with it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Static {
    pub addr: Ipv4,
    /// The prefix length, 0 to 32.
    pub prefix: u8,
    pub gateway: Option<Ipv4>,
    /// At most [`DNS_MAX`].
    pub dns: Vec<Ipv4>,
}

/// How one interface gets its address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IfaceConf {
    /// DHCP, falling back to a fixed address when no server answers.
    Dhcp {
        /// The DNS servers set by hand (`dhcp dns D …`), used in place of a lease's; empty
        /// for the lease's own. At most [`DNS_MAX`].
        dns: Vec<Ipv4>,
        fallback: Option<Static>,
    },
    Static(Static),
}

/// One interface's line.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Line {
    conf: IfaceConf,
    /// Marked `down`.
    down: bool,
}

/// The file's settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetConf {
    ifaces: BTreeMap<String, Line>,
    /// `answer_ping`: whether pings are answered (default yes).
    answer_ping: bool,
}

impl NetConf {
    /// How `iface` gets its address: its line, or DHCP for `net0` without one.
    pub fn get(&self, iface: &str) -> Option<&IfaceConf> {
        static DEFAULT: IfaceConf = IfaceConf::Dhcp {
            dns: Vec::new(),
            fallback: None,
        };
        match self.ifaces.get(iface) {
            Some(line) => Some(&line.conf),
            None if iface == "net0" => Some(&DEFAULT),
            None => None,
        }
    }

    /// `iface` gets its address by `conf` from now on; a `down` mark stays.
    pub fn set(&mut self, iface: &str, conf: IfaceConf) {
        self.ifaces
            .entry(iface.to_owned())
            .and_modify(|line| line.conf = conf.clone())
            .or_insert(Line { conf, down: false });
    }

    /// Whether `netd` answers an echo request addressed to the machine (`answer_ping`).
    pub fn answer_ping(&self) -> bool {
        self.answer_ping
    }

    /// Whether `iface`'s line marks it down.
    pub fn is_down(&self, iface: &str) -> bool {
        self.ifaces.get(iface).is_some_and(|line| line.down)
    }

    /// Marks `iface` down or up. An interface with no line gets one with its setting now
    /// ([`NetConf::get`]); one with no setting at all (not `net0`, no line) is left as it is.
    pub fn set_down(&mut self, iface: &str, down: bool) {
        if let Some(line) = self.ifaces.get_mut(iface) {
            line.down = down;
        } else if let Some(conf) = self.get(iface).cloned() {
            self.ifaces.insert(iface.to_owned(), Line { conf, down });
        }
    }

    /// Whether `self` and `other` set every interface alike, its setting and its `down`
    /// mark, and `answer_ping` alike, whatever lines each holds: `net0` with no line is on
    /// DHCP, as with `net0 = dhcp`.
    /// Comments are never part of the settings, so a comment-only difference is none.
    pub fn same_settings(&self, other: &NetConf) -> bool {
        self.answer_ping == other.answer_ping
            && self
                .ifaces
                .keys()
                .chain(other.ifaces.keys())
                .all(|i| self.get(i) == other.get(i) && self.is_down(i) == other.is_down(i))
    }

    /// The file's text for these settings (module docs): [`parse`] reads it back as they are.
    /// The heading comment names `net save`, the only way `netd` writes the file (R2).
    pub fn text(&self) -> String {
        let mut t = String::from("# Written by netd on net save: the settings running then.\n");
        for (iface, Line { conf, down }) in &self.ifaces {
            let setting = match conf {
                IfaceConf::Dhcp { dns, fallback } => {
                    let mut t = "dhcp".to_string();
                    t += &dns_text(dns);
                    if let Some(s) = fallback {
                        t += &format!(" fallback static {}", static_text(s));
                    }
                    t
                }
                IfaceConf::Static(s) => format!("static {}", static_text(s)),
            };
            let mark = if *down { "down " } else { "" };
            t += &format!("{iface} = {mark}{setting}\n");
        }
        // Only the setting that is not the default: `net save` keeps `answer_ping = no`.
        if !self.answer_ping {
            t += "answer_ping = no\n";
        }
        t
    }
}

/// Writes `text` as the file `path` (mode 0644): into `path` with `.new` added first, synced,
/// then renamed over `path`, so that a restart in between finds the old file or the new one,
/// never half of one (spec §5.6). On a failure the `.new` file is removed, `path` untouched.
pub fn save(path: &Path, text: &str) -> io::Result<()> {
    let mut new = path.as_os_str().to_owned();
    new.push(".new");
    let new = Path::new(&new);
    let written = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o644)
        .open(new)
        .and_then(|mut file| {
            file.write_all(text.as_bytes())?;
            file.sync_all()
        })
        .and_then(|()| fs::rename(new, path));
    if written.is_err() {
        let _ = fs::remove_file(new);
    }
    written
}

/// `A.B.C.D/N [gateway G] [dns D …]`, as [`parse_static`] reads it.
fn static_text(s: &Static) -> String {
    let mut t = format!("{}/{}", dotted(s.addr), s.prefix);
    if let Some(g) = s.gateway {
        t += &format!(" gateway {}", dotted(g));
    }
    t + &dns_text(&s.dns)
}

/// ` dns D …`, or nothing for no servers.
fn dns_text(dns: &[Ipv4]) -> String {
    let mut t = String::new();
    if !dns.is_empty() {
        t += " dns";
        for d in dns {
            t += &format!(" {}", dotted(*d));
        }
    }
    t
}

/// A line of the file that is refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfError {
    /// Counted from 1.
    pub line: usize,
    pub why: &'static str,
}

/// Reads the file's text. See the module docs.
pub fn parse(text: &str) -> Result<NetConf, ConfError> {
    let mut ifaces = BTreeMap::new();
    let mut answer_ping = None;
    for (i, raw) in text.lines().enumerate() {
        let line = i + 1;
        let err = |why| ConfError { line, why };
        let content = raw.split('#').next().unwrap_or("").trim();
        if content.is_empty() {
            continue;
        }
        let (key, value) = content
            .split_once('=')
            .ok_or(err("expected `name = setting`"))?;
        let key = key.trim();
        if key == "answer_ping" {
            let value = match value.trim() {
                "yes" => true,
                "no" => false,
                _ => return Err(err("answer_ping: expected yes or no")),
            };
            if answer_ping.replace(value).is_some() {
                return Err(err("answer_ping named twice"));
            }
            continue;
        }
        if !iface_name(key) {
            return Err(err("unknown interface"));
        }
        let mut words: &[&str] = &value.split_whitespace().collect::<Vec<_>>();
        let down = words.first() == Some(&"down");
        if down {
            words = &words[1..];
        }
        let conf = match words {
            ["dhcp", rest @ ..] => parse_dhcp(rest).map_err(err)?,
            ["static", rest @ ..] => IfaceConf::Static(parse_static(rest).map_err(err)?),
            [] => return Err(err("missing setting")),
            _ => return Err(err("expected dhcp, static or dhcp fallback static")),
        };
        if ifaces.insert(key.to_owned(), Line { conf, down }).is_some() {
            return Err(err("interface named twice"));
        }
    }
    Ok(NetConf {
        ifaces,
        answer_ping: answer_ping.unwrap_or(true),
    })
}

/// Whether `name` is a frame device's interface: `net` and a decimal number, at most
/// [`IFACE_NAME_MAX`] bytes.
pub fn iface_name(name: &str) -> bool {
    name.len() <= IFACE_NAME_MAX
        && name
            .strip_prefix("net")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// What follows `dhcp`: `[dns D …] [fallback static A.B.C.D/N …]`.
fn parse_dhcp(words: &[&str]) -> Result<IfaceConf, &'static str> {
    let mut rest = words;
    let mut dns = Vec::new();
    if let Some((&"dns", after)) = rest.split_first() {
        let end = after
            .iter()
            .position(|&w| w == "fallback")
            .unwrap_or(after.len());
        dns = parse_dns(&after[..end])?;
        rest = &after[end..];
    }
    let fallback = match rest {
        [] => None,
        ["fallback", "static", rest @ ..] => Some(parse_static(rest)?),
        _ => return Err("expected dhcp, static or dhcp fallback static"),
    };
    Ok(IfaceConf::Dhcp { dns, fallback })
}

/// One to [`DNS_MAX`] DNS servers, each a host's address or on loopback ([`dns_address`]).
fn parse_dns(words: &[&str]) -> Result<Vec<Ipv4>, &'static str> {
    if words.is_empty() {
        return Err("missing DNS server");
    }
    if words.len() > DNS_MAX {
        return Err("more than three DNS servers");
    }
    words
        .iter()
        .map(|d| {
            // A local resolver on loopback is fine; nothing that names no one host.
            parse_ipv4(d)
                .filter(|&a| dns_address(a))
                .ok_or("bad DNS server address")
        })
        .collect()
}

/// `A.B.C.D/N [gateway G] [dns D …]`.
fn parse_static(words: &[&str]) -> Result<Static, &'static str> {
    let (first, mut rest) = words.split_first().ok_or("missing address")?;
    let (addr, prefix) = first.split_once('/').ok_or("expected A.B.C.D/N")?;
    let addr = parse_ipv4(addr)
        .filter(|&a| host_address(a))
        .ok_or("bad address")?;
    let prefix = prefix
        .parse::<u8>()
        .ok()
        .filter(|&p| p <= 32 && !prefix.starts_with('+'))
        .filter(|_| prefix.len() == 1 || !prefix.starts_with('0'))
        .ok_or("bad prefix length")?;
    let mut gateway = None;
    let mut dns = Vec::new();
    while let Some((word, after)) = rest.split_first() {
        match *word {
            "gateway" if gateway.is_none() => {
                let (g, after) = after.split_first().ok_or("missing gateway address")?;
                let g = parse_ipv4(g)
                    .filter(|&a| host_address(a))
                    .ok_or("bad gateway address")?;
                if !gateway_on_network(addr, prefix, g) {
                    return Err("the gateway is not another machine on the interface's network");
                }
                gateway = Some(g);
                rest = after;
            }
            "gateway" => return Err("gateway named twice"),
            "dns" => {
                dns = parse_dns(after)?;
                rest = &[];
            }
            _ => return Err("unknown word after the address"),
        }
    }
    Ok(Static {
        addr,
        prefix,
        gateway,
        dns,
    })
}

/// Whether `a` can be a host's address on a network: not in 0.0.0.0/8 ("this network"),
/// 127.0.0.0/8 (loopback, which is `lo`'s alone) or 224.0.0.0/3 (multicast, reserved and the
/// broadcast address). The DHCP client applies the same rule to a lease (`iface`).
pub(crate) fn host_address(a: Ipv4) -> bool {
    a[0] != 0 && a[0] != 127 && a[0] < 224
}

/// Whether an interface at `addr`/`prefix` can use `gateway`: another machine on its own
/// network. smoltcp takes no ARP reply from outside the network, so a gateway there never
/// answers; nor does the interface's own address, or the network's own address or broadcast
/// address (which a /31 has none of). An interface with a /32 has no network, so no gateway.
pub(crate) fn gateway_on_network(addr: Ipv4, prefix: u8, gateway: Ipv4) -> bool {
    let hosts = u32::MAX.checked_shr(prefix.into()).unwrap_or(0);
    let (a, g) = (u32::from_be_bytes(addr), u32::from_be_bytes(gateway));
    let no_host = prefix < 31 && (g & hosts == 0 || g & hosts == hosts);
    a & !hosts == g & !hosts && a != g && !no_host
}

/// Whether `a` can be a DNS server's address: a host's ([`host_address`]) or a local resolver
/// on loopback. The DHCP client applies the same rule to a lease's servers (`iface`).
pub(crate) fn dns_address(a: Ipv4) -> bool {
    host_address(a) || a[0] == 127
}

/// A dotted quad of decimal numbers 0 to 255, each of one to three digits with no leading
/// zero (module docs).
fn parse_ipv4(text: &str) -> Option<Ipv4> {
    let mut out = [0u8; 4];
    let mut parts = text.split('.');
    for byte in &mut out {
        let part = parts.next()?;
        if part.is_empty()
            || part.len() > 3
            || (part.len() > 1 && part.starts_with('0'))
            || !part.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        *byte = part.parse().ok()?;
    }
    parts.next().is_none().then_some(out)
}
