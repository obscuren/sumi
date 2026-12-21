//! `nc`: a TCP or UDP connection to standard input and output (phase 11 spec §5.6; milestone 4
//! Task 10). A documented subset of OpenBSD's.
//!
//! `nc HOST PORT` connects; `nc -l [ADDR] PORT` waits for one connection. Either way it then
//! copies both ways: a listener until the other side ends, a client until standard input has
//! ended too. The sockets are `netd`'s, on `/svc/net`; a
//! name's address comes from `dnsd`. Listening anywhere but on loopback needs `privd`'s grant
//! `net.listen` (the policy, then the admin box), which `netd` is shown once, to bind the port,
//! and which is closed then: the listener keeps what it allowed.
//!
//! What it reads, says and copies is [`tools::nc`]; here are its sockets. Exit codes: 0 done
//! (also when `-w` ended an idle connection); 1 not connected, not allowed to listen, the
//! connection failed, or not all input was sent; 2 a bad command line; 3 on the Mac, which has
//! no `netd`, always.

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

/// The network, through `netd`, `dnsd` and `privd`.
#[cfg(target_os = "sumi")]
mod sumi {
    use std::io::{self, ErrorKind, Read, Write, stderr, stdin, stdout};
    use std::net::{Ipv4Addr, SocketAddrV4};
    use std::process::ExitCode;
    use std::time::Duration;

    use sumi_abi::WAIT_FOREVER;
    use sumi_net::{
        Kernel, Net, NetError, Sys, TcpListener, TcpReceiver, TcpSender, TcpStream, UdpSocket,
    };
    use sumi_proto::dns::TIMEOUT_DEFAULT_MS;
    use sumi_proto::privilege::NET_LISTEN;
    use sumi_proto::{NOT_FOUND, UNAVAILABLE};
    use sumi_rt::supervise::StatusName;
    use sumi_rt::{Handle, deadline_after, ns, privilege};
    use tools::nc::{
        Connection, DatagramReader, DatagramWriter, Network, Options, Outgoing, Proto,
        not_permitted,
    };

    /// How long `netd` may take to answer.
    const CALL_NS: u64 = 5_000_000_000;
    /// How long a grant may take: the person answers the admin box meanwhile.
    const GRANT_NS: u64 = 300_000_000_000;

    /// Does what `options` says.
    pub fn run(options: &Options) -> ExitCode {
        let Some(view) = ns::root() else {
            eprintln!("nc: no namespace");
            return ExitCode::from(1);
        };
        let mut sockets = Sockets { view };
        // The process ends here, and with it a thread that may still wait for input.
        ExitCode::from(tools::nc::run(
            options,
            &mut sockets,
            stdin(),
            stdout(),
            &mut stderr(),
        ))
    }

    /// `limit` from now, or never.
    fn until(limit: Option<Duration>) -> u64 {
        limit.map_or(WAIT_FOREVER, |limit| {
            deadline_after(u64::try_from(limit.as_nanos()).unwrap_or(WAIT_FOREVER))
        })
    }

    fn error(e: NetError) -> io::Error {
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

    /// The error of a `Bind`.
    fn bind_error(e: NetError) -> io::Error {
        match e {
            NetError::Busy => ErrorKind::AddrInUse.into(),
            NetError::Invalid => ErrorKind::AddrNotAvailable.into(),
            e => error(e),
        }
    }

    /// What makes `nc`'s connections, through the program's view.
    struct Sockets {
        view: Handle,
    }

    enum Listener {
        Tcp(TcpListener<Sys>),
        Udp(UdpSocket<Sys>),
    }

    impl Sockets {
        /// A connection to `/svc/net`. A socket stands on its own channel: this is needed only
        /// to open it.
        fn net(&self) -> io::Result<Net<Sys>> {
            Net::open(Sys, self.view, deadline_after(CALL_NS)).map_err(|status| {
                io::Error::other(match status {
                    NOT_FOUND => "no /svc/net here".into(),
                    UNAVAILABLE => "the network service is not running, or still starting".into(),
                    other => format!("/svc/net: {}", StatusName(other)),
                })
            })
        }

        /// Binds `at` and listens there, showing `grant`.
        fn bind(
            &self,
            proto: Proto,
            at: SocketAddrV4,
            grant: &mut Option<Handle>,
        ) -> io::Result<Listener> {
            let (net, addr, port) = (self.net()?, at.ip().octets(), at.port());
            let deadline = deadline_after(CALL_NS);
            Ok(match proto {
                Proto::Tcp => {
                    let mut listener =
                        TcpListener::bind(&net, addr, port, grant, deadline).map_err(bind_error)?;
                    listener.listen(1, deadline).map_err(error)?;
                    Listener::Tcp(listener)
                }
                Proto::Udp => Listener::Udp(
                    UdpSocket::bind(&net, addr, port, grant, deadline).map_err(bind_error)?,
                ),
            })
        }
    }

    impl Network for Sockets {
        type Listener = Listener;

        fn resolve(&mut self, name: &str) -> io::Result<Vec<Ipv4Addr>> {
            let deadline = deadline_after(u64::from(TIMEOUT_DEFAULT_MS) * 1_000_000);
            let found = sumi_net::resolve(Sys, self.view, name, deadline).map_err(error)?;
            Ok(found.addrs.into_iter().map(Ipv4Addr::from).collect())
        }

        fn connect(
            &mut self,
            proto: Proto,
            to: SocketAddrV4,
            limit: Option<Duration>,
        ) -> io::Result<Connection> {
            let net = self.net()?;
            match proto {
                Proto::Tcp => TcpStream::connect(&net, to.ip().octets(), to.port(), until(limit))
                    .map(tcp)
                    .map_err(error),
                Proto::Udp => {
                    let any = Ipv4Addr::UNSPECIFIED.octets();
                    let deadline = deadline_after(CALL_NS);
                    let socket =
                        UdpSocket::bind(&net, any, 0, &mut None, deadline).map_err(error)?;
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
            let ask = |target| {
                privilege::request(self.view, NET_LISTEN, target, deadline_after(GRANT_NS))
                    .map_err(|status| io::Error::other(not_permitted(status)))
            };
            let mut grant = target.map(ask).transpose()?;
            let listener = self.bind(proto, at, &mut grant);
            // Handed back by `netd` whatever it answered (invariant NET4). One connection is
            // all it was asked for.
            if let Some(grant) = grant {
                Sys.close(grant);
            }
            listener
        }

        fn accept(&mut self, listener: Listener) -> io::Result<(SocketAddrV4, Connection)> {
            match listener {
                Listener::Tcp(mut listener) => {
                    let (stream, (addr, port)) = listener.accept(WAIT_FOREVER).map_err(error)?;
                    Ok((SocketAddrV4::new(addr.into(), port), tcp(stream)))
                }
                Listener::Udp(mut socket) => {
                    let first = socket.recv_from(WAIT_FOREVER).map_err(error)?;
                    let from = SocketAddrV4::new(first.addr.into(), first.port);
                    Ok((from, udp(socket, from, first.bytes)?))
                }
            }
        }
    }

    impl Drop for Sockets {
        fn drop(&mut self) {
            Sys.close(self.view);
        }
    }

    /// The two directions of `stream`.
    fn tcp(stream: TcpStream<Sys>) -> Connection {
        let (receiver, sender) = stream.split();
        Connection {
            incoming: Box::new(TcpIncoming(receiver)),
            outgoing: Box::new(TcpOutgoing(sender)),
        }
    }

    struct TcpIncoming(TcpReceiver<Sys>);

    impl Read for TcpIncoming {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.0.read(buf, WAIT_FOREVER).map_err(error)
        }
    }

    struct TcpOutgoing(TcpSender<Sys>);

    impl Write for TcpOutgoing {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.write(bytes, WAIT_FOREVER).map_err(error)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Outgoing for TcpOutgoing {
        fn shutdown(&mut self) -> io::Result<()> {
            self.0.shutdown();
            Ok(())
        }
    }

    /// The two directions of `socket`, with `peer` alone; `first` has come from it already.
    fn udp(
        mut socket: UdpSocket<Sys>,
        peer: SocketAddrV4,
        first: Vec<u8>,
    ) -> io::Result<Connection> {
        let (addr, port) = (peer.ip().octets(), peer.port());
        socket
            .connect(addr, port, deadline_after(CALL_NS))
            .map_err(error)?;
        let (mut receiver, mut sender) = socket.split();
        let receive = move || {
            let datagram = receiver.recv_from(WAIT_FOREVER).map_err(error)?;
            let from = SocketAddrV4::new(datagram.addr.into(), datagram.port);
            Ok((from, datagram.bytes))
        };
        let send = move |bytes: &[u8]| {
            sender
                .send_to(addr, port, bytes, WAIT_FOREVER)
                .map_err(error)
        };
        Ok(Connection {
            incoming: Box::new(DatagramReader::new(peer, first, receive)),
            outgoing: Box::new(DatagramWriter(send)),
        })
    }
}
