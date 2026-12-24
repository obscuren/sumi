//! How a program gets its connection to a URL's server: over a [`Network`] of its own, which has
//! the sockets and knows whom to trust. Here are the order of the steps ([`connect`]), the
//! addresses of a name, and the words for a host that cannot be found and a network call that
//! failed.

use std::io::{self, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, ToSocketAddrs};
use std::path::Path;
use std::time::Duration;

use crate::Url;
use crate::host_port::Target;

/// What makes connections.
pub trait Network {
    /// A TCP connection. A read or write that waits for longer than the limit it was made with
    /// fails with [`io::ErrorKind::TimedOut`] or [`io::ErrorKind::WouldBlock`].
    type Stream: Read + Write;
    /// The same over TLS.
    type Secure: Read + Write;

    /// The addresses of `name`.
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::NotFound`] or [`io::ErrorKind::InvalidInput`] if there is no such host;
    /// anything else means that it could not be found out.
    fn resolve(&mut self, name: &str) -> io::Result<Vec<Ipv4Addr>>;

    /// Connects to `to` within `limit`, which then holds for each wait on the connection.
    ///
    /// # Errors
    ///
    /// Why it did not.
    fn connect(&mut self, to: SocketAddrV4, limit: Duration) -> io::Result<Self::Stream>;

    /// Reads whom to trust: only the authorities in the file `ca_cert`, or those of the system.
    ///
    /// # Errors
    ///
    /// Why that cannot be known, for the person.
    fn trust(&mut self, ca_cert: Option<&Path>) -> Result<(), String>;

    /// Makes `stream` a secure connection with `host`, its handshake done. [`Network::trust`]
    /// came before.
    ///
    /// # Errors
    ///
    /// Why it is none, for the person, without the host.
    fn secure(&mut self, stream: Self::Stream, host: &str) -> Result<Self::Secure, String>;
}

/// A connection to a server.
pub enum Connection<N: Network> {
    Plain(N::Stream),
    Secure(N::Secure),
}

impl<N: Network> Read for Connection<N> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Connection::Plain(s) => s.read(buf),
            Connection::Secure(s) => s.read(buf),
        }
    }
}

impl<N: Network> Write for Connection<N> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        match self {
            Connection::Plain(s) => s.write(bytes),
            Connection::Secure(s) => s.write(bytes),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Connection::Plain(s) => s.flush(),
            Connection::Secure(s) => s.flush(),
        }
    }
}

/// Connects to the first address of `url`'s host that takes it. For `https` the connection is
/// then made secure, and if that fails no other address is tried.
///
/// # Errors
///
/// Why there is no connection, for the person. The words say where the server is.
pub fn connect<N: Network>(
    network: &mut N,
    url: &Url,
    limit: Duration,
) -> Result<Connection<N>, String> {
    let mut failed = String::new();
    for addr in addresses(url.host(), |name| network.resolve(name))? {
        match network.connect(SocketAddrV4::new(addr, url.port()), limit) {
            Ok(stream) if url.secure() => {
                let host = url.host().label();
                let secured = network.secure(stream, &host);
                return secured
                    .map(Connection::Secure)
                    .map_err(|why| format!("{host}: {why}"));
            }
            Ok(stream) => return Ok(Connection::Plain(stream)),
            Err(e) => failed = format!("{url}: cannot connect to {addr}: {}", why(&e)),
        }
    }
    Err(failed)
}

/// The addresses of `host`, at least one. Those of a name are asked of `resolve`, whose error is
/// [`ErrorKind::NotFound`] or [`ErrorKind::InvalidInput`] if there is no such host; anything
/// else means that it could not be found out.
///
/// # Errors
///
/// Why there is none, for the person.
pub fn addresses(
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

/// Why a network call failed, in BSD's words. A network that is down
/// ([`ErrorKind::NetworkDown`]) is told in the error's own, which say how.
#[must_use]
pub fn why(e: &io::Error) -> String {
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
