//! `/etc/net.conf` (phase 11 spec §5.2): how each interface gets its address. One line per
//! interface, a `#` starting a comment:
//!
//! ```text
//! net0 = dhcp
//! net0 = static A.B.C.D/N [gateway G] [dns D …]
//! net0 = dhcp fallback static A.B.C.D/N [gateway G] [dns D …]
//! ```
//!
//! `dns` takes one to [`DNS_MAX`] addresses and ends the line, so `gateway` comes before it. An
//! interface's address and gateway must be a host's (not in 0/8, 127/8, multicast, reserved
//! or broadcast); a DNS server may also be on loopback. Each part of an address is decimal,
//! leading zeros included. A key is an interface named
//! after its frame device (`net` and a number); `lo` is fixed and is no key. An unknown key, a
//! second line for one interface or anything else malformed is an error naming its line, and
//! the whole file is refused. With no file, or no line for `net0`, `net0` uses DHCP.

use std::collections::BTreeMap;

use crate::Ipv4;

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
        fallback: Option<Static>,
    },
    Static(Static),
}

/// The file's settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetConf {
    ifaces: BTreeMap<String, IfaceConf>,
}

impl NetConf {
    /// How `iface` gets its address: its line, or DHCP for `net0` without one.
    pub fn get(&self, iface: &str) -> Option<&IfaceConf> {
        const DEFAULT: IfaceConf = IfaceConf::Dhcp { fallback: None };
        match self.ifaces.get(iface) {
            Some(conf) => Some(conf),
            None if iface == "net0" => Some(&DEFAULT),
            None => None,
        }
    }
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
        if !iface_name(key) {
            return Err(err("unknown interface"));
        }
        let words: Vec<&str> = value.split_whitespace().collect();
        let conf = match words.as_slice() {
            ["dhcp"] => IfaceConf::Dhcp { fallback: None },
            ["dhcp", "fallback", "static", rest @ ..] => IfaceConf::Dhcp {
                fallback: Some(parse_static(rest).map_err(err)?),
            },
            ["static", rest @ ..] => IfaceConf::Static(parse_static(rest).map_err(err)?),
            [] => return Err(err("missing setting")),
            _ => return Err(err("expected dhcp, static or dhcp fallback static")),
        };
        if ifaces.insert(key.to_owned(), conf).is_some() {
            return Err(err("interface named twice"));
        }
    }
    Ok(NetConf { ifaces })
}

/// Whether `name` is a frame device's interface: `net` and a decimal number, at most
/// [`IFACE_NAME_MAX`] bytes.
fn iface_name(name: &str) -> bool {
    name.len() <= IFACE_NAME_MAX
        && name
            .strip_prefix("net")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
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
        .ok_or("bad prefix length")?;
    let mut gateway = None;
    let mut dns = Vec::new();
    while let Some((word, after)) = rest.split_first() {
        match *word {
            "gateway" if gateway.is_none() => {
                let (g, after) = after.split_first().ok_or("missing gateway address")?;
                gateway = Some(
                    parse_ipv4(g)
                        .filter(|&a| host_address(a))
                        .ok_or("bad gateway address")?,
                );
                rest = after;
            }
            "gateway" => return Err("gateway named twice"),
            "dns" => {
                if after.is_empty() {
                    return Err("missing DNS server");
                }
                if after.len() > DNS_MAX {
                    return Err("more than three DNS servers");
                }
                for d in after {
                    // A local resolver on loopback is fine; nothing that names no one host.
                    dns.push(
                        parse_ipv4(d)
                            .filter(|&a| dns_address(a))
                            .ok_or("bad DNS server address")?,
                    );
                }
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

/// Whether `a` can be a DNS server's address: a host's ([`host_address`]) or a local resolver
/// on loopback. The DHCP client applies the same rule to a lease's servers (`iface`).
pub(crate) fn dns_address(a: Ipv4) -> bool {
    host_address(a) || a[0] == 127
}

/// A dotted quad of decimal numbers 0 to 255, each of one to three digits.
fn parse_ipv4(text: &str) -> Option<Ipv4> {
    let mut out = [0u8; 4];
    let mut parts = text.split('.');
    for byte in &mut out {
        let part = parts.next()?;
        if part.is_empty() || part.len() > 3 || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        *byte = part.parse().ok()?;
    }
    parts.next().is_none().then_some(out)
}
