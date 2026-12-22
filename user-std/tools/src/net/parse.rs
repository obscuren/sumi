//! Reading what the person typed: addresses, `net`'s changes and `ifconfig`'s command line.
//!
//! Everything wrong with an address is found here, with the reason, before `privd` or `netd` is
//! asked anything. The rules are `netd`'s own (its `conf` module, for `/etc/net.conf`): four
//! decimal numbers with no leading zero (some C libraries read `010` as octal), a prefix of 0 to
//! 32, a machine's address outside 0/8, 127/8 and 224/3, a gateway on the address's own network,
//! a DNS server's also on loopback.

use sumi_net::{Ipv4, Setting};
use sumi_proto::net::{IFACE_NAME_MAX, MAX_DNS, MAX_PREFIX, gateway_on_network};

use super::LO;
use super::show::addr_text;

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

/// A netmask (`255.255.255.0`, or as `ifconfig` shows it `0xffffff00`) as the prefix length it
/// means (24).
///
/// # Errors
///
/// What is wrong with `text`, for the person: neither form, or a mask with holes.
pub fn parse_netmask(text: &str) -> Result<u8, String> {
    let mask = match text.strip_prefix("0x") {
        // `from_str_radix` takes a sign too.
        Some(hex) if !hex.starts_with('+') => u32::from_str_radix(hex, 16)
            .map_err(|_| format!("{text}: expected a mask, as 0xffffff00 or 255.255.255.0"))?,
        _ => u32::from_be_bytes(parse_quad(text)?),
    };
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
    if let Some(gateway) = gateway
        && !gateway_on_network(addr, prefix, gateway)
    {
        return Err(format!(
            "gateway {}: not another machine on the network of {cidr}",
            addr_text(gateway)
        ));
    }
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

#[cfg(test)]
mod tests {
    use super::super::fixtures::{DNS, GATEWAY, ifconfig};
    use super::*;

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
            // As `ifconfig` shows it.
            ("0xffffff00", 24),
            ("0xFFFFFFFF", 32),
            ("0x0", 0),
        ] {
            assert_eq!(parse_netmask(mask), Ok(prefix), "{mask}");
        }
        assert_eq!(
            parse_netmask("255.0.255.0"),
            Err("255.0.255.0: not a netmask: its one bits must come first".into())
        );
        for mask in [
            "0.255.255.255",
            "255.255.255.256",
            "255.255.255.00",
            "24",
            "0xff00ff00",
            "0x00ffffff",
            "0xffffff",
            "0x",
            "0x+f",
            "0xffffff000",
            "0xfffffg00",
            "ffffff00",
        ] {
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

    /// `netd`'s rule ([`gateway_on_network`]), told before a password is asked for.
    #[test]
    fn gateway_must_be_another_machine_on_the_network() {
        let fixed = |cidr: &str, gateway: &str| {
            parse_change(&["static", "net0", cidr, "gateway", gateway]).map(|_| ())
        };
        for (cidr, gateway) in [
            ("10.0.2.15/24", "10.0.2.2"),
            ("10.0.2.15/8", "10.9.9.9"),
            ("10.0.2.15/0", "1.1.1.1"),
            ("10.0.2.14/31", "10.0.2.15"),
        ] {
            assert_eq!(fixed(cidr, gateway), Ok(()), "{cidr} {gateway}");
        }
        for (cidr, gateway) in [
            ("10.0.2.15/24", "10.0.3.1"),
            ("10.0.2.15/24", "10.0.2.15"),
            ("10.0.2.15/24", "10.0.2.0"),
            ("10.0.2.15/24", "10.0.2.255"),
            ("10.0.2.13/30", "10.0.2.15"),
            ("10.0.2.15/31", "10.0.2.16"),
            ("10.0.2.15/32", "10.0.2.2"),
        ] {
            let why = format!("gateway {gateway}: not another machine on the network of {cidr}");
            assert_eq!(fixed(cidr, gateway), Err(why));
        }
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
}
