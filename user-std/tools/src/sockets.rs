//! What `nc` and `fetch` share over `std::net`: the words for a host that cannot be found and a
//! network call that failed, and the addresses of a name ([`resolve`]). On Sumi also the
//! connection to `netd` (`net`) of the tools that ask it more than `std::net` can: `ping`,
//! `net` and `ifconfig`, over `sumi-net`.

use std::io::{self, ErrorKind};
use std::net::{Ipv4Addr, SocketAddr, ToSocketAddrs};

use crate::host_port::Target;

#[cfg(target_os = "sumi")]
pub use service::{CALL_NS, net};

/// Why a network call failed, in BSD's words. A network that is down
/// ([`ErrorKind::NetworkDown`]) is told in the error's own, which say how.
pub(crate) fn why(e: &io::Error) -> String {
    match e.kind() {
        ErrorKind::ConnectionRefused => "Connection refused".into(),
        ErrorKind::ConnectionReset => "Connection reset by peer".into(),
        ErrorKind::TimedOut => "Operation timed out".into(),
        ErrorKind::HostUnreachable | ErrorKind::NetworkUnreachable => "No route to host".into(),
        ErrorKind::PermissionDenied => "Permission denied".into(),
        ErrorKind::AddrInUse => "Address already in use".into(),
        ErrorKind::AddrNotAvailable => "Can't assign requested address".into(),
        ErrorKind::OutOfMemory => "Cannot allocate memory".into(),
        ErrorKind::ResourceBusy => "No buffer space available".into(),
        // The kind's words, not the error's own.
        ErrorKind::BrokenPipe | ErrorKind::InvalidInput => e.kind().to_string(),
        _ => crate::reason(e),
    }
}

/// The addresses of `host`, at least one. Those of a name are asked of `resolve`, whose error is
/// [`ErrorKind::NotFound`] or [`ErrorKind::InvalidInput`] if there is no such host; anything
/// else means that it could not be found out.
///
/// # Errors
///
/// Why there is none, for the person.
pub(crate) fn addresses(
    host: &Target,
    resolve: impl FnOnce(&str) -> io::Result<Vec<Ipv4Addr>>,
) -> Result<Vec<Ipv4Addr>, String> {
    let name = match host {
        Target::Addr(addr) => return Ok(vec![Ipv4Addr::from(*addr)]),
        Target::Name(name) => name,
    };
    let why = match resolve(name) {
        Ok(addrs) if !addrs.is_empty() => return Ok(addrs),
        Ok(_) => "Unknown host",
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::InvalidInput) => {
            "Unknown host"
        }
        Err(_) => "Host name lookup failure",
    };
    Err(format!("cannot resolve {name}: {why}"))
}

/// The IPv4 addresses of `name`, for [`addresses`]. An IPv6 one is left out.
///
/// # Errors
///
/// [`ErrorKind::NotFound`] or [`ErrorKind::InvalidInput`] if there is no such host; anything
/// else means that it could not be found out.
pub fn resolve(name: &str) -> io::Result<Vec<Ipv4Addr>> {
    // Any port will do: only the addresses are wanted.
    let found = (name, 0).to_socket_addrs()?;
    Ok(found
        .filter_map(|addr| match addr {
            SocketAddr::V4(addr) => Some(*addr.ip()),
            SocketAddr::V6(_) => None,
        })
        .collect())
}

/// The connection to `netd`.
#[cfg(target_os = "sumi")]
mod service {
    use sumi_net::{Net, Sys};
    use sumi_proto::{NOT_FOUND, UNAVAILABLE};
    use sumi_rt::supervise::StatusName;
    use sumi_rt::{Handle, deadline_after};

    /// How long `netd` may take to answer.
    pub const CALL_NS: u64 = 5_000_000_000;

    /// A new connection to `/svc/net` through `view`. A socket stands on its own channel: this
    /// is needed only to open it.
    ///
    /// # Errors
    ///
    /// Why there is none, for the person.
    pub fn net(view: Handle) -> Result<Net<Sys>, String> {
        Net::open(Sys, view, deadline_after(CALL_NS)).map_err(|status| match status {
            NOT_FOUND => "no /svc/net here".into(),
            UNAVAILABLE => "the network service is not running, or still starting".into(),
            other => format!("/svc/net: {}", StatusName(other)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `std`'s sockets give each error a text of their own. The person reads the same words
    /// whatever that text is, but for the kinds that only the text explains.
    #[test]
    fn a_sockets_own_text_does_not_change_the_words() {
        for (kind, words) in [
            (ErrorKind::ConnectionRefused, "Connection refused"),
            (ErrorKind::ConnectionReset, "Connection reset by peer"),
            (ErrorKind::TimedOut, "Operation timed out"),
            (ErrorKind::HostUnreachable, "No route to host"),
            (ErrorKind::PermissionDenied, "Permission denied"),
            (ErrorKind::AddrInUse, "Address already in use"),
            (
                ErrorKind::AddrNotAvailable,
                "Can't assign requested address",
            ),
            (ErrorKind::OutOfMemory, "Cannot allocate memory"),
            (ErrorKind::ResourceBusy, "No buffer space available"),
            (ErrorKind::BrokenPipe, "broken pipe"),
            (ErrorKind::InvalidInput, "invalid input parameter"),
        ] {
            assert_eq!(why(&io::Error::new(kind, "its own text")), words);
            assert_eq!(why(&kind.into()), words);
        }
    }

    /// There are three ways to have no network, and only the text tells which one it is.
    #[test]
    fn a_network_that_is_down_says_how() {
        for text in [
            "this program has no network: /svc/net is not in its view",
            "the network service is not running, is still starting, or has no room now",
            "the network service has stopped, and the socket with it",
        ] {
            assert_eq!(why(&io::Error::new(ErrorKind::NetworkDown, text)), text);
        }
    }

    /// An IPv6 address reads as a name, and has no address that can be used.
    #[test]
    fn an_ipv6_address_is_an_unknown_host() {
        for name in ["::1", "fe80::1", "::ffff:10.0.2.2"] {
            assert_eq!(resolve(name).unwrap(), Vec::<Ipv4Addr>::new());
            assert_eq!(
                addresses(&Target::Name(name.into()), resolve),
                Err(format!("cannot resolve {name}: Unknown host"))
            );
        }
    }
}
