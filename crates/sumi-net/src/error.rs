//! What an error means to a program: the kind `std::io` gives it.

use sumi_proto::UNSUPPORTED;

use crate::NetError;

/// The call an error came from, as far as its meaning depends on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum During {
    /// Opening a TCP connection.
    Connect,
    /// Opening and binding a listener or a UDP socket.
    Bind,
    /// Accepting a connection.
    Accept,
    /// Reading from or writing to a connection.
    Stream,
    /// A UDP socket's datagrams, and choosing its peer.
    Datagram,
    /// The calls that need a connection that stands, or a peer: a connection's `local_addr`,
    /// `peer_addr` and `shutdown`, and a UDP socket's `peer_addr`.
    Peer,
    /// Any other request: `listen`, an option, or a listener's or UDP socket's local address.
    Request,
}

/// The kinds of `std::io::ErrorKind` a network error can have, by the same names. `std` turns
/// one into the other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    AddrInUse,
    AddrNotAvailable,
    BrokenPipe,
    ConnectionRefused,
    ConnectionReset,
    HostUnreachable,
    InvalidInput,
    NetworkDown,
    NotConnected,
    NotFound,
    Other,
    OutOfMemory,
    PermissionDenied,
    ResourceBusy,
    TimedOut,
    Unsupported,
}

impl NetError {
    /// The kind of this error when it came from the call `during`.
    ///
    /// `netd_gone` is whether the call was on a listener or a UDP socket whose `netd` is gone
    /// ([`ErrorState::netd_gone`](crate::ErrorState::netd_gone)): such a socket never works
    /// again, and [`Kind::NetworkDown`] says so where [`Kind::ConnectionReset`] would have a
    /// server try again at once. For a connection it is `false`, as a connection that lost its
    /// `netd` is reset like any other.
    ///
    /// A [`Deadline`](NetError::Deadline) is [`Kind::TimedOut`]; a caller that did not mean to
    /// wait at all calls it something else itself.
    pub fn kind(self, during: During, netd_gone: bool) -> Kind {
        match self {
            NetError::Reset => match during {
                // Only a connection's.
                During::Connect | During::Stream => Kind::ConnectionReset,
                _ if netd_gone => Kind::NetworkDown,
                _ => Kind::ConnectionReset,
            },
            NetError::Refused => Kind::ConnectionRefused,
            NetError::Closed => Kind::BrokenPipe,
            NetError::TimedOut | NetError::Deadline => Kind::TimedOut,
            NetError::Unreachable => Kind::HostUnreachable,
            NetError::AccessDenied => Kind::PermissionDenied,
            NetError::NoMemory => Kind::OutOfMemory,
            NetError::Busy => match during {
                During::Bind => Kind::AddrInUse,
                _ => Kind::ResourceBusy,
            },
            NetError::Invalid => match during {
                During::Bind => Kind::AddrNotAvailable,
                During::Peer => Kind::NotConnected,
                _ => Kind::InvalidInput,
            },
            NetError::NotFound => Kind::NotFound,
            NetError::Other(UNSUPPORTED) => Kind::Unsupported,
            NetError::Declined(_) | NetError::Other(_) => Kind::Other,
        }
    }
}

#[cfg(test)]
mod tests {
    use alloc::string::String;

    use During::*;
    use NetError as E;

    use super::*;

    const EVERY_CALL: [During; 7] = [Connect, Bind, Accept, Stream, Datagram, Peer, Request];

    /// The table of the phase 11 milestone 5 plan (Task 3), row by row.
    #[test]
    fn each_error_has_its_kind() {
        let same = |e: NetError, kind: Kind| {
            for during in EVERY_CALL {
                assert_eq!(e.clone().kind(during, false), kind, "{e:?} {during:?}");
            }
        };
        same(E::Reset, Kind::ConnectionReset);
        same(E::Refused, Kind::ConnectionRefused);
        same(E::Closed, Kind::BrokenPipe);
        same(E::TimedOut, Kind::TimedOut);
        same(E::Deadline, Kind::TimedOut);
        same(E::Unreachable, Kind::HostUnreachable);
        same(E::AccessDenied, Kind::PermissionDenied);
        same(E::NoMemory, Kind::OutOfMemory);
        same(E::NotFound, Kind::NotFound);
        same(E::Other(UNSUPPORTED), Kind::Unsupported);
        same(E::Declined(String::new()), Kind::Other);
        same(E::Other(sumi_proto::IO), Kind::Other);
        for during in EVERY_CALL {
            let busy = match during {
                Bind => Kind::AddrInUse,
                _ => Kind::ResourceBusy,
            };
            let invalid = match during {
                Bind => Kind::AddrNotAvailable,
                Peer => Kind::NotConnected,
                _ => Kind::InvalidInput,
            };
            // `netd` gone. What only a connection does is reset; `Peer` can be a UDP socket's
            // `peer_addr`.
            let gone = match during {
                Connect => Kind::ConnectionReset,
                Bind => Kind::NetworkDown,
                Accept => Kind::NetworkDown,
                Stream => Kind::ConnectionReset,
                Datagram => Kind::NetworkDown,
                Peer => Kind::NetworkDown,
                Request => Kind::NetworkDown,
            };
            assert_eq!(E::Busy.kind(during, false), busy, "{during:?}");
            assert_eq!(E::Invalid.kind(during, false), invalid, "{during:?}");
            assert_eq!(E::Reset.kind(during, true), gone, "{during:?}");
            // Another error keeps its meaning when `netd` is gone.
            assert_eq!(E::Deadline.kind(during, true), Kind::TimedOut);
        }
    }
}
