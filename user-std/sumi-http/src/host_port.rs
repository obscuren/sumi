//! What a URL and the network tools' command lines have alike: a host, an address, a port, a time
//! limit, a whole number.

use std::net::Ipv4Addr;
use std::time::Duration;

use sumi_proto::net::Ipv4;

/// The other side.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Target {
    Addr(Ipv4),
    /// A name for `dnsd`.
    Name(String),
}

impl Target {
    /// The host as the person wrote it.
    #[must_use]
    pub fn label(&self) -> String {
        match self {
            Target::Addr(addr) => Ipv4Addr::from(*addr).to_string(),
            Target::Name(name) => name.clone(),
        }
    }
}

/// An address (a machine's, or loopback's), or a name. Digits and dots are always meant as an
/// address.
///
/// # Errors
///
/// What is wrong with the address, for the person.
pub fn parse_target(text: &str) -> Result<Target, String> {
    if !text.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return Ok(Target::Name(text.into()));
    }
    match text.parse::<Ipv4Addr>() {
        Ok(addr) if addr.is_loopback() => Ok(Target::Addr(addr.octets())),
        _ => parse_addr(text).map(Target::Addr),
    }
}

/// `text` as a decimal number of at most `max`, with no sign and no leading zero.
///
/// # Errors
///
/// What is wrong with `text`, for the person.
pub fn number(text: &str, max: u8) -> Result<u8, String> {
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
///
/// # Errors
///
/// What is wrong with `text`, for the person.
pub fn parse_quad(text: &str) -> Result<Ipv4, String> {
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

/// `text` as a whole number with no sign.
#[must_use]
pub fn whole<T: std::str::FromStr>(text: &str) -> Option<T> {
    text.bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| text.parse().ok())?
}

/// A port, 1 to 65535.
///
/// # Errors
///
/// What is wrong with `text`, for the person.
pub fn parse_port(text: &str) -> Result<u16, String> {
    if let Some((from, to)) = text.split_once('-')
        && whole::<u16>(from).is_some()
        && whole::<u16>(to).is_some()
    {
        return Err(format!("{text}: one port at a time, not a range"));
    }
    whole(text)
        .filter(|&port| port > 0)
        .ok_or_else(|| format!("{text}: not a port (1 to 65535)"))
}

/// Whole seconds, at least 1.
///
/// # Errors
///
/// What is wrong with `text`, for the person.
pub fn parse_timeout(text: &str) -> Result<Duration, String> {
    whole::<u32>(text)
        .filter(|&s| s > 0)
        .map(|s| Duration::from_secs(s.into()))
        .ok_or_else(|| format!("invalid timeout: '{text}'"))
}
