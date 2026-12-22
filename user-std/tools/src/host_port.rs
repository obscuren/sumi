//! What `ping`, `nc` and `fetch` read alike: a host, a port, a time limit, a whole number.

use std::net::Ipv4Addr;
use std::time::Duration;

use sumi_net::Ipv4;

use crate::net::parse_addr;

/// The other side.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Addr(Ipv4),
    /// A name for `dnsd`.
    Name(String),
}

impl Target {
    /// The host as the person wrote it.
    pub(crate) fn label(&self) -> String {
        match self {
            Target::Addr(addr) => Ipv4Addr::from(*addr).to_string(),
            Target::Name(name) => name.clone(),
        }
    }
}

/// An address (a machine's, or loopback's), or a name. Digits and dots are always meant as an
/// address.
pub(crate) fn parse_target(text: &str) -> Result<Target, String> {
    if !text.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return Ok(Target::Name(text.into()));
    }
    match text.parse::<Ipv4Addr>() {
        Ok(addr) if addr.is_loopback() => Ok(Target::Addr(addr.octets())),
        _ => parse_addr(text).map(Target::Addr),
    }
}

/// `text` as a whole number with no sign.
pub(crate) fn whole<T: std::str::FromStr>(text: &str) -> Option<T> {
    text.bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| text.parse().ok())?
}

pub(crate) fn parse_port(text: &str) -> Result<u16, String> {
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
pub(crate) fn parse_timeout(text: &str) -> Result<Duration, String> {
    whole::<u32>(text)
        .filter(|&s| s > 0)
        .map(|s| Duration::from_secs(s.into()))
        .ok_or_else(|| format!("invalid timeout: '{text}'"))
}
