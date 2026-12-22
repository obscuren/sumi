//! `nc`: a TCP or UDP connection to standard input and output (phase 11 spec §5.6; milestone 4
//! Task 10). A documented subset of OpenBSD's.
//!
//! `nc HOST PORT` connects; `nc -l [ADDR] PORT` waits for one connection. Either way it then
//! copies both ways: a listener until the other side ends, a client until standard input has
//! ended too. The sockets are `std::net`'s. Listening anywhere but on loopback needs `privd`'s
//! grant `net.listen` (the policy, then the admin box), which `netd` is shown once, to bind the
//! port (`std::os::sumi::net`), and which is closed then: the listener keeps what it allowed.
//!
//! What it reads, says and copies is [`tools::nc`]; here are its sockets. Exit codes: 0 done;
//! 1 not connected, not allowed to listen, the connection failed, or it did not take all input;
//! 2 a bad command line; 3 on the Mac, which has no `netd`, always. It is 0 with input unsent
//! when `-w` ended an idle connection, and when `-l` ended with the other side.

#![cfg_attr(target_os = "sumi", feature(sumi_ext))]

use std::process::ExitCode;

use tools::nc::parse;
use tools::specs::NC;

fn main() -> ExitCode {
    match parse(&NC.args()) {
        Ok(options) => sumi::run(&options),
        Err(why) => NC.usage_error(&why),
    }
}

/// The Mac has no `netd` to ask.
#[cfg(not(target_os = "sumi"))]
mod sumi {
    pub fn run(_: &tools::nc::Options) -> std::process::ExitCode {
        tools::only_on_sumi("nc")
    }
}

/// The network, and `privd`.
#[cfg(target_os = "sumi")]
mod sumi {
    use std::io::{self, ErrorKind, Write, stderr, stdin, stdout};
    use std::net::{
        Ipv4Addr, Shutdown, SocketAddr, SocketAddrV4, TcpListener, TcpStream, UdpSocket,
    };
    use std::os::sumi::handle::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::os::sumi::net::{TcpListenerExt, UdpSocketExt};
    use std::process::ExitCode;
    use std::time::Duration;

    use sumi_proto::net::MAX_DATAGRAM;
    use sumi_proto::privilege::NET_LISTEN;
    use sumi_rt::{Handle, deadline_after, ns, privilege};
    use tools::nc::{
        Connection, DatagramReader, DatagramWriter, Network, Options, Outgoing, Proto,
        not_permitted,
    };

    /// How long a grant may take: the person answers the admin box meanwhile.
    const GRANT_NS: u64 = 300_000_000_000;

    /// Does what `options` says.
    pub fn run(options: &Options) -> ExitCode {
        // The process ends here, and with it a thread that may still wait for input.
        ExitCode::from(tools::nc::run(
            options,
            &mut Nc,
            stdin(),
            stdout(),
            &mut stderr(),
        ))
    }

    /// The owner of `h`, which closes it.
    fn owned(h: Handle) -> OwnedHandle {
        // SAFETY: only called with a handle just received, which nothing else owns or closes.
        unsafe { OwnedHandle::from_raw_handle(h.0) }
    }

    /// `privd`'s grant to listen at `target` (`tcp:7000`), good for one use.
    fn listen_grant(target: &str) -> io::Result<OwnedHandle> {
        let view = ns::root()
            .map(owned)
            .ok_or_else(|| io::Error::other("no namespace"))?;
        privilege::request(
            Handle(view.as_raw_handle()),
            NET_LISTEN,
            target,
            deadline_after(GRANT_NS),
        )
        .map(owned)
        .map_err(|status| io::Error::other(not_permitted(status)))
    }

    /// The other side's address. Sumi's sockets have IPv4 ones only.
    fn v4(addr: SocketAddr) -> io::Result<SocketAddrV4> {
        match addr {
            SocketAddr::V4(addr) => Ok(addr),
            SocketAddr::V6(_) => Err(ErrorKind::Unsupported.into()),
        }
    }

    /// What makes `nc`'s connections.
    struct Nc;

    enum Listener {
        Tcp(TcpListener),
        Udp(UdpSocket),
    }

    impl Network for Nc {
        type Listener = Listener;

        fn resolve(&mut self, name: &str) -> io::Result<Vec<Ipv4Addr>> {
            tools::sockets::resolve(name)
        }

        fn connect(
            &mut self,
            proto: Proto,
            to: SocketAddrV4,
            limit: Option<Duration>,
        ) -> io::Result<Connection> {
            match proto {
                Proto::Tcp => tcp(match limit {
                    Some(limit) => TcpStream::connect_timeout(&to.into(), limit)?,
                    None => TcpStream::connect(to)?,
                }),
                Proto::Udp => {
                    let any = (Ipv4Addr::UNSPECIFIED, 0);
                    let socket = UdpSocket::bind(any).map_err(|e| match e.kind() {
                        // No port was asked for, so none is taken: there is no room.
                        ErrorKind::AddrInUse => ErrorKind::ResourceBusy.into(),
                        _ => e,
                    })?;
                    udp(socket, to, Vec::new())
                }
            }
        }

        fn listen(
            &mut self,
            proto: Proto,
            at: SocketAddrV4,
            target: Option<&str>,
        ) -> io::Result<Listener> {
            let mut grant = target.map(listen_grant).transpose()?;
            // Without a target no grant is shown, not even one `nc` was started with.
            let listener = match proto {
                Proto::Tcp => TcpListener::bind_with_grant(at, &mut grant).map(Listener::Tcp),
                Proto::Udp => UdpSocket::bind_with_grant(at, &mut grant).map(Listener::Udp),
            };
            // Handed back by `netd` whatever it answered (invariant NET4), and closed: one
            // connection is all it was asked for.
            drop(grant);
            listener
        }

        fn accept(&mut self, listener: Listener) -> io::Result<(SocketAddrV4, Connection)> {
            match listener {
                Listener::Tcp(listener) => {
                    let (stream, from) = listener.accept()?;
                    Ok((v4(from)?, tcp(stream)?))
                }
                Listener::Udp(socket) => {
                    let (from, first) = datagram(&socket, &mut vec![0; MAX_DATAGRAM])?;
                    Ok((from, udp(socket, from, first)?))
                }
            }
        }
    }

    /// The two directions of `stream`.
    fn tcp(stream: TcpStream) -> io::Result<Connection> {
        Ok(Connection {
            incoming: Box::new(stream.try_clone()?),
            outgoing: Box::new(TcpOutgoing(stream)),
        })
    }

    struct TcpOutgoing(TcpStream);

    impl Write for TcpOutgoing {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.write(bytes)
        }

        fn flush(&mut self) -> io::Result<()> {
            self.0.flush()
        }
    }

    impl Outgoing for TcpOutgoing {
        fn shutdown(&mut self) -> io::Result<()> {
            self.0.shutdown(Shutdown::Write)
        }
    }

    /// Waits for the next datagram: its sender and all its bytes. `buf` has room for the
    /// largest.
    fn datagram(socket: &UdpSocket, buf: &mut [u8]) -> io::Result<(SocketAddrV4, Vec<u8>)> {
        let (n, from) = socket.recv_from(buf)?;
        Ok((v4(from)?, buf[..n].to_vec()))
    }

    /// The two directions of `socket`, with `peer` alone; `first` has come from it already.
    fn udp(socket: UdpSocket, peer: SocketAddrV4, first: Vec<u8>) -> io::Result<Connection> {
        socket.connect(peer)?;
        let receiver = socket.try_clone()?;
        let mut buf = vec![0; MAX_DATAGRAM];
        // What others sent before the `connect` still comes: the reader passes it over.
        let receive = move || datagram(&receiver, &mut buf);
        let send = move |bytes: &[u8]| socket.send(bytes).map(drop);
        Ok(Connection {
            incoming: Box::new(DatagramReader::new(peer, first, receive)),
            outgoing: Box::new(DatagramWriter(send)),
        })
    }
}
