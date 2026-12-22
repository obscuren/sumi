//! Sumi's additions to `std::net` (phase 11): binding with a listen grant the program holds.
//!
//! A port that others than this machine's own programs may reach needs a listen grant for its
//! protocol and number (invariant NET4). A service with `net_listen` in its configuration is
//! started with its grants, and the plain `bind` finds them by itself. A program that got one
//! another way, from `privd` or by taking it from [`startup`](crate::os::sumi::startup), shows
//! it here.

use crate::io;
use crate::net::{TcpListener, ToSocketAddrs, UdpSocket};
use crate::os::sumi::handle::OwnedHandle;
use crate::sys::{FromInner, net as imp};

/// Sumi's additions to [`TcpListener`].
pub impl(self) trait TcpListenerExt: Sized {
    /// As [`TcpListener::bind`], but `grant` is shown to `netd` for each address tried, and no
    /// grant the process was started with is.
    ///
    /// `netd` hands the grant back whatever it answers, so it is in `grant` again afterwards,
    /// to listen again with later; the listener does not need it any more. The grant is lost,
    /// and `grant` `None`, only if `netd` ends before it answers, or if the program has no room
    /// for the answer (its memory or its handle table is full) in about 10 s of trying. No
    /// further address is tried then, and the error is the one that lost it. `None` given is no
    /// grant: enough for a loopback address.
    fn bind_with_grant<A: ToSocketAddrs>(
        addr: A,
        grant: &mut Option<OwnedHandle>,
    ) -> io::Result<Self>;
}

impl TcpListenerExt for TcpListener {
    fn bind_with_grant<A: ToSocketAddrs>(
        addr: A,
        grant: &mut Option<OwnedHandle>,
    ) -> io::Result<TcpListener> {
        imp::TcpListener::bind_with_grant(addr, grant).map(TcpListener::from_inner)
    }
}

/// Sumi's additions to [`UdpSocket`].
pub impl(self) trait UdpSocketExt: Sized {
    /// As [`UdpSocket::bind`], with `grant` shown and handed back as
    /// [`TcpListenerExt::bind_with_grant`] does. A socket bound with a grant receives from any
    /// sender; one bound without, on an ephemeral port, only from those it has sent to.
    fn bind_with_grant<A: ToSocketAddrs>(
        addr: A,
        grant: &mut Option<OwnedHandle>,
    ) -> io::Result<Self>;
}

impl UdpSocketExt for UdpSocket {
    fn bind_with_grant<A: ToSocketAddrs>(
        addr: A,
        grant: &mut Option<OwnedHandle>,
    ) -> io::Result<UdpSocket> {
        imp::UdpSocket::bind_with_grant(addr, grant).map(UdpSocket::from_inner)
    }
}
