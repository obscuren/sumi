//! What `nc` and `fetch` share: the words for a host that cannot be found and a network call
//! that failed, and on Sumi the sockets themselves ([`Sockets`]), over `sumi-net`. The
//! connection to `netd` ([`net`]) is every network tool's.
//!
//! The words are for [`io::Error`]s, so they stay when the sockets become `std::net`'s; the
//! Sumi part goes then.

use std::io::{self, ErrorKind};
use std::net::Ipv4Addr;

use crate::host_port::Target;

#[cfg(target_os = "sumi")]
pub use service::{CALL_NS, Sockets, error, net, until};

/// Why a network call failed, in BSD's words.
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

/// The network, through `netd` and `dnsd`.
#[cfg(target_os = "sumi")]
mod service {
    use std::io::{self, ErrorKind};
    use std::net::{Ipv4Addr, SocketAddrV4};
    use std::time::Duration;

    use sumi_abi::WAIT_FOREVER;
    use sumi_net::{Kernel, Net, NetError, Sys, TcpStream};
    use sumi_proto::dns::TIMEOUT_DEFAULT_MS;
    use sumi_proto::{NOT_FOUND, UNAVAILABLE};
    use sumi_rt::supervise::StatusName;
    use sumi_rt::{Handle, deadline_after, ns};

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

    /// `limit` from now, or never.
    #[must_use]
    pub fn until(limit: Option<Duration>) -> u64 {
        limit.map_or(WAIT_FOREVER, |limit| {
            deadline_after(u64::try_from(limit.as_nanos()).unwrap_or(WAIT_FOREVER))
        })
    }

    /// `e` as `std`'s sockets give it.
    #[must_use]
    pub fn error(e: NetError) -> io::Error {
        match e {
            NetError::Reset => ErrorKind::ConnectionReset.into(),
            NetError::Refused => ErrorKind::ConnectionRefused.into(),
            NetError::TimedOut | NetError::Deadline => ErrorKind::TimedOut.into(),
            NetError::Unreachable => ErrorKind::HostUnreachable.into(),
            NetError::AccessDenied => ErrorKind::PermissionDenied.into(),
            NetError::NoMemory => ErrorKind::OutOfMemory.into(),
            NetError::NotFound => ErrorKind::NotFound.into(),
            NetError::Invalid => ErrorKind::InvalidInput.into(),
            NetError::Closed => ErrorKind::BrokenPipe.into(),
            NetError::Busy => ErrorKind::ResourceBusy.into(),
            other => io::Error::other(format!("{other:?}")),
        }
    }

    /// What makes a program's connections, through its view.
    pub struct Sockets {
        view: Handle,
    }

    impl Sockets {
        /// `None` if the program has no view.
        #[must_use]
        pub fn open() -> Option<Sockets> {
            ns::root().map(|view| Sockets { view })
        }

        /// The view, which stays this one's to close.
        #[must_use]
        pub fn view(&self) -> Handle {
            self.view
        }

        /// [`net`], through the program's view.
        ///
        /// # Errors
        ///
        /// Why there is none.
        pub fn net(&self) -> io::Result<Net<Sys>> {
            net(self.view).map_err(io::Error::other)
        }

        /// The addresses of `name`.
        ///
        /// # Errors
        ///
        /// [`ErrorKind::NotFound`] or [`ErrorKind::InvalidInput`] if there is no such host;
        /// anything else means that it could not be found out.
        pub fn resolve(&self, name: &str) -> io::Result<Vec<Ipv4Addr>> {
            let deadline = deadline_after(u64::from(TIMEOUT_DEFAULT_MS) * 1_000_000);
            let found = sumi_net::resolve(Sys, self.view, name, deadline).map_err(error)?;
            Ok(found.addrs.into_iter().map(Ipv4Addr::from).collect())
        }

        /// A TCP connection to `to`, made within `limit`.
        ///
        /// # Errors
        ///
        /// Why there is none.
        pub fn connect(
            &self,
            to: SocketAddrV4,
            limit: Option<Duration>,
        ) -> io::Result<TcpStream<Sys>> {
            TcpStream::connect(&self.net()?, to.ip().octets(), to.port(), until(limit))
                .map_err(error)
        }
    }

    impl Drop for Sockets {
        fn drop(&mut self) {
            Sys.close(self.view);
        }
    }
}
