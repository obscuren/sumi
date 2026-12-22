//! `nc` (phase 11 spec §5.6): a subset of OpenBSD's.
//!
//! - **Reading** the command line: [`parse`], and [`listen_target`], what a listener needs
//!   permission for.
//! - **Texts**, OpenBSD's.
//! - **The run**: [`run`], over [`Network`], which makes the connections.
//! - **The relay**: [`relay`] copies both ways at once, over any `Read` and an [`Outgoing`],
//!   which is `Write` with the one call it lacks. [`DatagramReader`] and [`DatagramWriter`] make
//!   them of a UDP socket.
//!
//! The sockets themselves are in the binary, which is all that changes when they become
//! `std::net`'s.
//!
//! When it ends is OpenBSD's rule. A listener ends when the other side does, once it has sent
//! what it had read. A client goes on sending until its input ends too: the other side may have
//! nothing to say and still want all of it.
//!
//! Unlike OpenBSD's, it says why a connection failed without `-v` too, except with `-z`, and
//! input that the connection did not take makes it exit 1. Two ends are none of these, and exit
//! 0 as OpenBSD's do, whatever was not sent: `-w` running out, also while input waits to go out,
//! and for a listener the other side's end, which leaves the input it has not read yet.

use std::io::{self, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddrV4};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use crate::host_port::{Target, parse_port, parse_target, parse_timeout};
use crate::net::parse_addr;
use crate::sockets::{addresses, why};

// Reading.

/// The two protocols.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Proto {
    Tcp,
    Udp,
}

impl Proto {
    /// `tcp` or `udp`.
    #[must_use]
    pub fn word(self) -> &'static str {
        match self {
            Proto::Tcp => "tcp",
            Proto::Udp => "udp",
        }
    }
}

/// Which side opens the connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mode {
    Connect {
        host: Target,
        port: u16,
        /// `-z`: only see whether it can be made.
        probe: bool,
    },
    Listen(SocketAddrV4),
}

/// What the command line asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    pub mode: Mode,
    pub proto: Proto,
    /// `-w`.
    pub timeout: Option<Duration>,
    /// `-v`.
    pub verbose: bool,
    /// `-N`.
    pub shutdown_at_eof: bool,
}

/// Reads `nc`'s arguments.
///
/// # Errors
///
/// What is wrong with them.
pub fn parse(args: &sumi_args::Parsed) -> Result<Options, String> {
    let words: Vec<&str> = args.operands.iter().map(String::as_str).collect();
    let proto = if args.has("u") {
        Proto::Udp
    } else {
        Proto::Tcp
    };
    let probe = args.has("z");
    let mode = if args.has("l") {
        if probe {
            return Err("cannot use -z and -l".into());
        }
        let (addr, port) = match *words.as_slice() {
            [port] => (Ipv4Addr::UNSPECIFIED, port),
            [addr, port] => (parse_own_addr(addr)?, port),
            [] => return Err("missing port".into()),
            _ => return Err("too many operands".into()),
        };
        Mode::Listen(SocketAddrV4::new(addr, parse_port(port)?))
    } else {
        // A UDP port that takes nothing looks like one that does not answer.
        if probe && proto == Proto::Udp {
            return Err("cannot use -z and -u: a UDP port does not tell whether it is open".into());
        }
        let (host, port) = match *words.as_slice() {
            [host, port] => (parse_target(host)?, port),
            [] => return Err("missing host and port".into()),
            [_] => return Err("missing port".into()),
            _ => return Err("too many operands".into()),
        };
        Mode::Connect {
            host,
            port: parse_port(port)?,
            probe,
        }
    };
    Ok(Options {
        mode,
        proto,
        timeout: args.value("w").map(parse_timeout).transpose()?,
        verbose: args.has("v"),
        shutdown_at_eof: args.has("N"),
    })
}

/// An address to listen on: every one (0.0.0.0), loopback's, or a machine's.
fn parse_own_addr(text: &str) -> Result<Ipv4Addr, String> {
    match text.parse::<Ipv4Addr>() {
        Ok(addr) if addr.is_unspecified() || addr.is_loopback() => Ok(addr),
        _ => parse_addr(text).map(Ipv4Addr::from),
    }
}

/// What `privd`'s `net.listen` is asked for: the protocol and port, or `None` when no
/// permission is needed (a connection made, or a listener that only this machine reaches).
#[must_use]
pub fn listen_target(options: &Options) -> Option<String> {
    match options.mode {
        Mode::Listen(at) if !at.ip().is_loopback() => {
            Some(format!("{}:{}", options.proto.word(), at.port()))
        }
        _ => None,
    }
}

// Texts.

/// `HOST`, or `HOST (ADDR)` for a name.
fn shown_host(host: &Target, addr: Ipv4Addr) -> String {
    match host {
        Target::Addr(_) => host.label(),
        Target::Name(name) => format!("{name} ({addr})"),
    }
}

/// Why `privd` gave no permission to listen, for the person. `NOT_FOUND` is not its own answer:
/// `/svc/privilege` is not in the program's view, as under Fude's `only net`.
#[cfg(any(test, target_os = "sumi"))]
#[must_use]
pub fn not_permitted(status: sumi_proto::Status) -> String {
    use sumi_proto::{BUSY, CANCELLED, NOT_FOUND, Status, UNAVAILABLE, from_error};
    const ACCESS_DENIED: Status = from_error(sumi_abi::Error::AccessDenied);
    match status {
        ACCESS_DENIED => "not allowed".into(),
        CANCELLED => "cancelled".into(),
        BUSY => "privd is busy; try again".into(),
        NOT_FOUND => "this program may not ask for a listen grant".into(),
        UNAVAILABLE => crate::net::PRIVD_UNAVAILABLE.into(),
        other => format!("privd: status {other}"),
    }
}

// The run.

/// The direction of a connection that takes data; the other is any `Read`, whose 0 is the end.
pub trait Outgoing: Write + Send {
    /// Tells the other side that no more comes.
    ///
    /// # Errors
    ///
    /// The socket's.
    fn shutdown(&mut self) -> io::Result<()>;
}

/// A connection, its two directions apart so that a thread each can wait for them.
pub struct Connection {
    pub incoming: Box<dyn Read + Send>,
    pub outgoing: Box<dyn Outgoing>,
}

/// What makes connections. An error's words are shown after what was tried.
pub trait Network {
    /// A socket others can connect to.
    type Listener;

    /// The addresses of `name`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::NotFound`] or [`ErrorKind::InvalidInput`] if there is no such host;
    /// anything else means that it could not be found out.
    fn resolve(&mut self, name: &str) -> io::Result<Vec<Ipv4Addr>>;

    /// Connects to `to`, for at most `limit`.
    ///
    /// # Errors
    ///
    /// Why it did not.
    fn connect(
        &mut self,
        proto: Proto,
        to: SocketAddrV4,
        limit: Option<Duration>,
    ) -> io::Result<Connection>;

    /// Listens at `at`, asking the person's permission for `target` ([`listen_target`]) first
    /// if there is one. The permission is given back before this returns.
    ///
    /// # Errors
    ///
    /// Why it does not.
    fn listen(
        &mut self,
        proto: Proto,
        at: SocketAddrV4,
        target: Option<&str>,
    ) -> io::Result<Self::Listener>;

    /// Waits for the first connection (for UDP, the first datagram, whose sender it is with),
    /// and listens no more.
    ///
    /// # Errors
    ///
    /// Why none can come.
    fn accept(&mut self, listener: Self::Listener) -> io::Result<(SocketAddrV4, Connection)>;
}

/// Does what `options` says: the exit code. Messages go to `said`.
pub fn run(
    options: &Options,
    network: &mut impl Network,
    input: impl Read + Send + 'static,
    out: impl Write + Send + 'static,
    said: &mut impl Write,
) -> u8 {
    // Standard error that cannot be written to leaves nobody to tell.
    let mut say = |line: String| drop(writeln!(said, "{line}"));
    let connection = match &options.mode {
        Mode::Connect { host, port, probe } => {
            match connect(options, host, *port, *probe, network, &mut say) {
                Some(_) if *probe => return 0,
                made => made,
            }
        }
        Mode::Listen(at) => listen(options, *at, network, &mut say),
    };
    let Some(connection) = connection else {
        return 1;
    };
    let ending = Ending {
        with_peer: matches!(options.mode, Mode::Listen(_)),
        shutdown_at_eof: options.shutdown_at_eof,
        idle: options.timeout,
    };
    match relay(connection, input, out, ending) {
        Ok(()) => 0,
        Err(why) => {
            say(format!("nc: {why}"));
            1
        }
    }
}

/// Connects to the first address of `host` that takes it.
fn connect(
    options: &Options,
    host: &Target,
    port: u16,
    probe: bool,
    network: &mut impl Network,
    say: &mut impl FnMut(String),
) -> Option<Connection> {
    let addrs = match addresses(host, |name| network.resolve(name)) {
        Ok(addrs) => addrs,
        Err(why) => {
            say(format!("nc: {why}"));
            return None;
        }
    };
    let proto = options.proto;
    for addr in addrs {
        let shown = shown_host(host, addr);
        match network.connect(proto, SocketAddrV4::new(addr, port), options.timeout) {
            Ok(connection) => {
                // As OpenBSD's: a probe says so without -v too. Nothing was sent yet with UDP,
                // so nothing is known.
                if (options.verbose || probe) && proto == Proto::Tcp {
                    say(format!(
                        "Connection to {shown} {port} port [tcp/*] succeeded!"
                    ));
                }
                return Some(connection);
            }
            Err(e) if options.verbose || !probe => say(format!(
                "nc: connect to {shown} port {port} ({}) failed: {}",
                proto.word(),
                why(&e)
            )),
            Err(_) => {}
        }
    }
    None
}

/// Waits at `at` for a connection.
fn listen(
    options: &Options,
    at: SocketAddrV4,
    network: &mut impl Network,
    say: &mut impl FnMut(String),
) -> Option<Connection> {
    let proto = options.proto;
    let (addr, port) = (at.ip(), at.port());
    let accepted = network
        .listen(proto, at, listen_target(options).as_deref())
        .and_then(|listener| {
            if options.verbose {
                let state = match proto {
                    Proto::Tcp => "Listening",
                    Proto::Udp => "Bound",
                };
                say(format!("{state} on {addr} {port}"));
            }
            network.accept(listener)
        });
    match accepted {
        Ok((from, connection)) => {
            if options.verbose {
                say(format!(
                    "Connection received on {} {}",
                    from.ip(),
                    from.port()
                ));
            }
            Some(connection)
        }
        Err(e) => {
            say(format!(
                "nc: listen on {addr} port {port} ({}) failed: {}",
                proto.word(),
                why(&e)
            ));
            None
        }
    }
}

// The relay.

/// The most bytes read at once, OpenBSD's.
const CHUNK: usize = 16 * 1024;

/// When a relay ends, and what it tells the other side.
#[derive(Clone, Copy, Debug, Default)]
pub struct Ending {
    /// The end of what arrives is the end, as for a listener. Without it, input is still sent
    /// until it ends too.
    pub with_peer: bool,
    /// The other side is told when the input ends.
    pub shutdown_at_eof: bool,
    /// How long nothing may move either way.
    pub idle: Option<Duration>,
}

/// How sending ended.
enum Sent {
    /// With the input, all of it sent.
    All,
    /// The connection takes no more. Why is the receiving side's to learn.
    Refused,
    /// For another reason, for the person.
    Failed(String),
}

/// How far a relay is.
struct Progress {
    /// When data last moved, either way.
    moved: Instant,
    /// Input was read and is not all sent yet.
    holding: bool,
    /// Set when nothing more arrives: the other side's end, or what failed.
    received: Option<Result<(), String>>,
    /// Set when nothing more is sent.
    sent: Option<Sent>,
}

impl Progress {
    /// How the relay ended, if it has.
    fn outcome(&self, with_peer: bool) -> Option<Result<(), String>> {
        match (&self.received, &self.sent) {
            (Some(Err(why)), _) | (_, Some(Sent::Failed(why))) => Some(Err(why.clone())),
            (Some(Ok(())), Some(Sent::Refused)) => {
                Some(Err("the connection ended before all input was sent".into()))
            }
            (Some(Ok(())), Some(Sent::All)) => Some(Ok(())),
            (Some(Ok(())), None) if with_peer && !self.holding => Some(Ok(())),
            _ => None,
        }
    }

    /// What is left at `now` of `limit` without any data moving; `None` once it is over.
    fn left(&self, limit: Duration, now: Instant) -> Option<Duration> {
        limit
            .checked_sub(now.saturating_duration_since(self.moved))
            .filter(|left| !left.is_zero())
    }
}

/// The [`Progress`] a relay's threads share.
struct Shared {
    progress: Mutex<Progress>,
    changed: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Progress> {
        self.progress.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Notes that data moved.
    fn moved(&self) {
        self.lock().moved = Instant::now();
    }

    /// Notes a change that may end the relay.
    fn change(&self, change: impl FnOnce(&mut Progress)) {
        change(&mut self.lock());
        self.changed.notify_all();
    }

    /// Writes all of `bytes` to `to`, noting each part that went: a slow reader is no idle one.
    fn write(&self, to: &mut dyn Write, mut bytes: &[u8]) -> io::Result<()> {
        while !bytes.is_empty() {
            match to.write(bytes) {
                Ok(0) => return Err(ErrorKind::WriteZero.into()),
                Ok(n) => {
                    bytes = &bytes[n..];
                    self.moved();
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// Waits until the relay ends, or nothing has moved for its limit.
    fn wait(&self, ending: Ending) -> Result<(), String> {
        let mut progress = self.lock();
        loop {
            if let Some(outcome) = progress.outcome(ending.with_peer) {
                return outcome;
            }
            progress = match ending.idle {
                None => self
                    .changed
                    .wait(progress)
                    .unwrap_or_else(PoisonError::into_inner),
                Some(limit) => match progress.left(limit, Instant::now()) {
                    None => return Ok(()),
                    Some(left) => {
                        self.changed
                            .wait_timeout(progress, left)
                            .unwrap_or_else(PoisonError::into_inner)
                            .0
                    }
                },
            };
        }
    }
}

/// Copies `input` to the connection and what arrives on it to `out`, both at once.
///
/// - Without [`Ending::with_peer`] it ends when both the input and what arrives have ended;
///   with it, when what arrives has, once the input already read is sent.
/// - The end of `input` is told to the other side only with [`Ending::shutdown_at_eof`].
/// - A connection where nothing moved for [`Ending::idle`] ends, which is no failure.
/// - A failure of either direction ends it at once. A connection that only takes no more goes on
///   until what arrives ends, which tells why.
///
/// Each direction has a thread. One that still waits when this returns ends with the program,
/// and the connection closes then.
///
/// # Errors
///
/// Why it ended early, or that not all input was sent, for the person.
pub fn relay(
    connection: Connection,
    mut input: impl Read + Send + 'static,
    mut out: impl Write + Send + 'static,
    ending: Ending,
) -> Result<(), String> {
    let Connection {
        mut incoming,
        mut outgoing,
    } = connection;
    let shared = Arc::new(Shared {
        progress: Mutex::new(Progress {
            moved: Instant::now(),
            holding: false,
            received: None,
            sent: None,
        }),
        changed: Condvar::new(),
    });
    let no_thread = |e: io::Error| format!("cannot start a thread: {}", why(&e));

    let ours = Arc::clone(&shared);
    // Holds the sending direction until the relay ends: dropped before, it would tell the other
    // side that no more comes, which is for `shutdown_at_eof` to say.
    let _sending = thread::Builder::new()
        .name("send".into())
        .spawn(move || {
            let sent = send(&mut input, &mut *outgoing, ending.shutdown_at_eof, &ours);
            ours.change(|p| p.sent = Some(sent));
            outgoing
        })
        .map_err(no_thread)?;
    let ours = Arc::clone(&shared);
    thread::Builder::new()
        .name("receive".into())
        .spawn(move || {
            let received = receive(&mut *incoming, &mut out, &ours);
            ours.change(|p| p.received = Some(received));
        })
        .map_err(no_thread)?;
    shared.wait(ending)
}

/// Copies `input` to `outgoing` until either ends.
fn send(
    input: &mut dyn Read,
    outgoing: &mut dyn Outgoing,
    shutdown_at_eof: bool,
    shared: &Shared,
) -> Sent {
    // The connection's end, not a failure of its own.
    let ended = |e: &io::Error| {
        matches!(
            e.kind(),
            ErrorKind::BrokenPipe | ErrorKind::ConnectionReset | ErrorKind::NotConnected
        )
    };
    let failed = |e: io::Error| Sent::Failed(format!("cannot send: {}", why(&e)));
    let mut chunk = vec![0; CHUNK];
    loop {
        let got = match input.read(&mut chunk) {
            Ok(got) => got,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Sent::Failed(format!("standard input: {}", crate::reason(&e))),
        };
        shared.change(|p| {
            p.moved = Instant::now();
            p.holding = got > 0;
        });
        if got == 0 {
            return match shutdown_at_eof.then(|| outgoing.shutdown()) {
                Some(Err(e)) if !ended(&e) => failed(e),
                _ => Sent::All,
            };
        }
        match shared.write(outgoing, &chunk[..got]) {
            Ok(()) => shared.change(|p| p.holding = false),
            Err(e) if ended(&e) => return Sent::Refused,
            Err(e) => return failed(e),
        }
    }
}

/// Copies `incoming` to `out` until it ends.
fn receive(incoming: &mut dyn Read, out: &mut dyn Write, shared: &Shared) -> Result<(), String> {
    let mut chunk = vec![0; CHUNK];
    loop {
        match incoming.read(&mut chunk) {
            Ok(0) => return Ok(()),
            Ok(got) => {
                shared.moved();
                // Flushed, since a line may not be whole yet.
                shared
                    .write(out, &chunk[..got])
                    .and_then(|()| out.flush())
                    .map_err(|e| format!("standard output: {}", crate::reason(&e)))?;
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(format!("connection failed: {}", why(&e))),
        }
    }
}

// UDP.

/// The most bytes sent in a datagram: what an Ethernet frame carries, as `netd` does not
/// split one over several packets.
const DATAGRAM_MAX: usize = 1500 - 28;

/// Whether `e` only means that there was no room for one datagram: it is lost, as others may be
/// on their way, and the socket goes on.
fn one_lost(e: &io::Error) -> bool {
    matches!(e.kind(), ErrorKind::OutOfMemory | ErrorKind::ResourceBusy)
}

/// The sending direction of a UDP socket, over what sends one datagram to its peer. What is
/// written at once is one datagram, or several if it is long.
pub struct DatagramWriter<F>(pub F);

impl<F: FnMut(&[u8]) -> io::Result<()>> Write for DatagramWriter<F> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let datagram = &bytes[..bytes.len().min(DATAGRAM_MAX)];
        match (self.0)(datagram) {
            Err(e) if !one_lost(&e) => Err(e),
            _ => Ok(datagram.len()),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<F: FnMut(&[u8]) -> io::Result<()> + Send> Outgoing for DatagramWriter<F> {
    /// UDP has no end to tell of.
    fn shutdown(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The receiving direction of a UDP socket, over what waits for one datagram and gives it with
/// its sender. It reads as one stream the datagrams of its peer; another's, and an empty one,
/// which would read as the end, are passed over.
pub struct DatagramReader<F> {
    peer: SocketAddrV4,
    receive: F,
    /// Received and not read yet.
    unread: Vec<u8>,
}

impl<F: FnMut() -> io::Result<(SocketAddrV4, Vec<u8>)>> DatagramReader<F> {
    /// Reads `first`, already received from `peer`, then what `receive` gives.
    pub fn new(peer: SocketAddrV4, first: Vec<u8>, receive: F) -> DatagramReader<F> {
        DatagramReader {
            peer,
            receive,
            unread: first,
        }
    }
}

impl<F: FnMut() -> io::Result<(SocketAddrV4, Vec<u8>)>> Read for DatagramReader<F> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while self.unread.is_empty() {
            match (self.receive)() {
                Ok((from, bytes)) if from == self.peer => self.unread = bytes,
                Ok(_) => {}
                // One of ours, which `netd` had no room for.
                Err(e) if one_lost(&e) => {}
                Err(e) => return Err(e),
            }
        }
        let n = buf.len().min(self.unread.len());
        buf[..n].copy_from_slice(&self.unread[..n]);
        self.unread.drain(..n);
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use std::net::{Shutdown, TcpListener, TcpStream};
    use std::sync::mpsc;

    use super::*;
    use crate::specs;

    const LOCAL: Ipv4Addr = Ipv4Addr::LOCALHOST;
    /// Longer than any step of a test takes.
    const LONG: Duration = Duration::from_secs(20);

    fn options(line: &str) -> Result<Options, String> {
        let words = line.split_whitespace().map(String::from);
        match specs::NC.parse(words) {
            Ok(args) => parse(&args),
            Err(sumi_args::Usage::Error(why)) => Err(why),
            Err(sumi_args::Usage::Help) => panic!("{line}: help"),
        }
    }

    // Reading.

    #[test]
    fn nc_parses_openbsd_subset() {
        let plain = Options {
            mode: Mode::Connect {
                host: Target::Name("web.test".into()),
                port: 80,
                probe: false,
            },
            proto: Proto::Tcp,
            timeout: None,
            verbose: false,
            shutdown_at_eof: false,
        };
        assert_eq!(options("web.test 80"), Ok(plain.clone()));
        assert_eq!(
            options("-u -w 5 -v -N web.test 80"),
            Ok(Options {
                proto: Proto::Udp,
                timeout: Some(Duration::from_secs(5)),
                verbose: true,
                shutdown_at_eof: true,
                ..plain.clone()
            })
        );
        assert_eq!(
            options("-zv 127.0.0.1 80"),
            Ok(Options {
                mode: Mode::Connect {
                    host: Target::Addr([127, 0, 0, 1]),
                    port: 80,
                    probe: true,
                },
                verbose: true,
                ..plain.clone()
            })
        );
        for (line, addr) in [
            ("-l 7000", Ipv4Addr::UNSPECIFIED),
            ("-l 0.0.0.0 7000", Ipv4Addr::UNSPECIFIED),
            ("-l 127.0.0.1 7000", LOCAL),
            ("-l 10.0.2.15 7000", Ipv4Addr::new(10, 0, 2, 15)),
        ] {
            assert_eq!(
                options(line),
                Ok(Options {
                    mode: Mode::Listen(SocketAddrV4::new(addr, 7000)),
                    ..plain.clone()
                }),
                "{line}"
            );
        }
    }

    #[test]
    fn nc_refuses_the_rest() {
        for (line, why) in [
            ("-e sh h 80", "unknown option -e"),
            ("-c h 80", "unknown option -c"),
            ("-k -l 80", "unknown option -k"),
            ("-p 1 h 80", "unknown option -p"),
            ("h 20-25", "20-25: one port at a time, not a range"),
            ("h 0", "0: not a port (1 to 65535)"),
            ("h 65536", "65536: not a port (1 to 65535)"),
            ("h +80", "+80: not a port (1 to 65535)"),
            ("h http", "http: not a port (1 to 65535)"),
            ("", "missing host and port"),
            ("h", "missing port"),
            ("h 80 81", "too many operands"),
            ("-l", "missing port"),
            ("-l 127.0.0.1 80 81", "too many operands"),
            ("-w 0 h 80", "invalid timeout: '0'"),
            ("-w 1.5 h 80", "invalid timeout: '1.5'"),
            ("-z -l 80", "cannot use -z and -l"),
            (
                "-z -u h 80",
                "cannot use -z and -u: a UDP port does not tell whether it is open",
            ),
            ("0.0.0.0 80", "0.0.0.0: not an address a machine can have"),
            ("010.0.2.2 80", "010.0.2.2: 010 has a leading zero"),
            ("-l 10.0.2.300 80", "10.0.2.300: 300 is more than 255"),
        ] {
            assert_eq!(options(line), Err(why.into()), "{line}");
        }
        // Only an address can be listened on.
        assert!(options("-l web.test 80").is_err());
    }

    #[test]
    fn listen_outside_loopback_asks_privd() {
        for (line, target) in [
            ("-l 7000", Some("tcp:7000")),
            ("-l 0.0.0.0 7000", Some("tcp:7000")),
            ("-l 10.0.2.15 7000", Some("tcp:7000")),
            ("-l -u 7000", Some("udp:7000")),
            ("-l 127.0.0.1 7000", None),
            ("-l -u 127.0.0.1 7000", None),
            ("-l 127.8.0.1 7000", None),
            ("10.0.2.2 7000", None),
        ] {
            assert_eq!(
                listen_target(&options(line).unwrap()).as_deref(),
                target,
                "{line}"
            );
        }
    }

    // Fakes: what the tests hold is the other side.

    /// Brings each message as one read; the end when its sender is dropped.
    struct FakeIncoming(mpsc::Receiver<io::Result<Vec<u8>>>);

    impl Read for FakeIncoming {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let Ok(message) = self.0.recv() else {
                return Ok(0);
            };
            let message = message?;
            buf[..message.len()].copy_from_slice(&message);
            Ok(message.len())
        }
    }

    /// What the other side sees of the sending direction.
    #[derive(Debug, PartialEq, Eq)]
    enum Seen {
        Data(Vec<u8>),
        /// Data that could not be sent.
        Lost,
        Shutdown,
        Dropped,
    }

    struct FakeOutgoing {
        seen: mpsc::Sender<Seen>,
        fails: Option<ErrorKind>,
        shutdown_fails: Option<ErrorKind>,
    }

    impl Write for FakeOutgoing {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if let Some(kind) = self.fails {
                let _ = self.seen.send(Seen::Lost);
                return Err(kind.into());
            }
            let _ = self.seen.send(Seen::Data(bytes.to_vec()));
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Outgoing for FakeOutgoing {
        fn shutdown(&mut self) -> io::Result<()> {
            let _ = self.seen.send(Seen::Shutdown);
            self.shutdown_fails.map_or(Ok(()), |kind| Err(kind.into()))
        }
    }

    impl Drop for FakeOutgoing {
        fn drop(&mut self) {
            let _ = self.seen.send(Seen::Dropped);
        }
    }

    /// Standard output, seen as it is written.
    struct FakeOut(mpsc::Sender<Vec<u8>>);

    impl Write for FakeOut {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            let _ = self.0.send(bytes.to_vec());
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// Standard output, read once the relay has ended.
    #[derive(Clone, Default)]
    struct Kept(Arc<Mutex<Vec<u8>>>);

    impl Kept {
        fn bytes(&self) -> Vec<u8> {
            self.0.lock().unwrap().clone()
        }
    }

    impl Write for Kept {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().write(bytes)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// Standard input that brings what is sent to it, and waits.
    fn typed() -> (mpsc::Sender<io::Result<Vec<u8>>>, FakeIncoming) {
        let (keys, messages) = mpsc::channel();
        (keys, FakeIncoming(messages))
    }

    /// The other side of a fake connection.
    struct Peer {
        sends: mpsc::Sender<io::Result<Vec<u8>>>,
        sees: mpsc::Receiver<Seen>,
    }

    fn connection(fails: Option<ErrorKind>) -> (Connection, Peer) {
        let (sends, incoming) = typed();
        let (seen, sees) = mpsc::channel();
        let connection = Connection {
            incoming: Box::new(incoming),
            outgoing: Box::new(FakeOutgoing {
                seen,
                fails,
                shutdown_fails: None,
            }),
        };
        (connection, Peer { sends, sees })
    }

    /// Runs `run` in a thread, for a test that fails when it does not end: what it gives.
    fn started<T: Send + 'static>(run: impl FnOnce() -> T + Send + 'static) -> mpsc::Receiver<T> {
        let (ended, result) = mpsc::channel();
        thread::spawn(move || {
            let _ = ended.send(run());
        });
        result
    }

    // The relay.

    const CLIENT: Ending = Ending {
        with_peer: false,
        shutdown_at_eof: false,
        idle: None,
    };
    const LISTENER: Ending = Ending {
        with_peer: true,
        ..CLIENT
    };

    /// Each side speaks only once it has heard the other, first one way round and then the
    /// other, while the other direction waits.
    #[test]
    #[allow(non_snake_case)]
    fn relay_copies_both_ways_and_honours_N() {
        for (shutdown_at_eof, with_peer) in
            [(false, false), (true, false), (false, true), (true, true)]
        {
            let ending = Ending {
                shutdown_at_eof,
                with_peer,
                idle: None,
            };
            let (connection, peer) = connection(None);
            let (keys, input) = typed();
            let (out, shown) = mpsc::channel();
            let relaying = thread::spawn(move || relay(connection, input, FakeOut(out), ending));
            // Nothing typed holds nothing back.
            peer.sends.send(Ok(b"hello".to_vec())).unwrap();
            assert_eq!(shown.recv_timeout(LONG).unwrap(), b"hello");
            // Nothing arriving holds nothing back.
            keys.send(Ok(b"typed\n".to_vec())).unwrap();
            assert_eq!(
                peer.sees.recv_timeout(LONG).unwrap(),
                Seen::Data(b"typed\n".to_vec())
            );
            drop(keys);
            if shutdown_at_eof {
                assert_eq!(peer.sees.recv_timeout(LONG).unwrap(), Seen::Shutdown);
            }
            // The end of the input is not the end.
            peer.sends.send(Ok(b"late".to_vec())).unwrap();
            assert_eq!(shown.recv_timeout(LONG).unwrap(), b"late");
            // Without -N the other side was told nothing, not even by a dropped socket.
            assert_eq!(peer.sees.try_recv(), Err(mpsc::TryRecvError::Empty));
            drop(peer.sends);
            assert_eq!(relaying.join().unwrap(), Ok(()));
        }
    }

    #[test]
    fn relay_ends_when_the_peer_closes_with_stdin_closed() {
        for ending in [CLIENT, LISTENER] {
            let (connection, peer) = connection(None);
            peer.sends
                .send(Ok(b"hello from ncpeer\n".to_vec()))
                .unwrap();
            drop(peer.sends);
            let out = Kept::default();
            assert_eq!(relay(connection, io::empty(), out.clone(), ending), Ok(()));
            assert_eq!(out.bytes(), b"hello from ncpeer\n");
        }
    }

    #[test]
    fn a_listeners_relay_ends_while_input_still_waits() {
        let (connection, peer) = connection(None);
        let (keys, input) = typed();
        drop(peer.sends);
        assert_eq!(relay(connection, input, Kept::default(), LISTENER), Ok(()));
        drop(keys);
    }

    #[test]
    fn a_clients_relay_goes_on_sending_after_the_peers_end() {
        let (connection, peer) = connection(None);
        let (keys, input) = typed();
        let relaying = thread::spawn(move || relay(connection, input, Kept::default(), CLIENT));
        drop(peer.sends);
        for line in [b"one", b"two"] {
            // Long enough for a relay that ends to have ended.
            thread::sleep(Duration::from_millis(50));
            keys.send(Ok(line.to_vec())).unwrap();
            assert_eq!(
                peer.sees.recv_timeout(LONG).unwrap(),
                Seen::Data(line.to_vec())
            );
        }
        assert!(!relaying.is_finished());
        drop(keys);
        assert_eq!(relaying.join().unwrap(), Ok(()));
    }

    /// Takes one byte a write, each when the test lets it, and notes it after.
    struct SlowOutgoing {
        lets: mpsc::Receiver<()>,
        seen: mpsc::Sender<u8>,
    }

    impl Write for SlowOutgoing {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.lets.recv().map_err(|_| ErrorKind::BrokenPipe)?;
            let _ = self.seen.send(bytes[0]);
            Ok(1)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Outgoing for SlowOutgoing {
        fn shutdown(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// A relay of `ending` that has read "held", which its peer takes byte by byte: what the
    /// peer sends with, what lets a byte go, and what went.
    #[allow(clippy::type_complexity)]
    fn holding(
        ending: Ending,
    ) -> (
        thread::JoinHandle<Result<(), String>>,
        mpsc::Sender<io::Result<Vec<u8>>>,
        mpsc::Sender<()>,
        mpsc::Receiver<u8>,
    ) {
        let (sends, incoming) = typed();
        let (letting, lets) = mpsc::channel();
        let (seen, sees) = mpsc::channel();
        let connection = Connection {
            incoming: Box::new(incoming),
            outgoing: Box::new(SlowOutgoing { lets, seen }),
        };
        let (keys, input) = typed();
        keys.send(Ok(b"held".to_vec())).unwrap();
        let relaying = thread::spawn(move || {
            let ended = relay(connection, input, Kept::default(), ending);
            // Input waits until the relay has ended.
            drop(keys);
            ended
        });
        letting.send(()).unwrap();
        assert_eq!(sees.recv_timeout(LONG), Ok(b'h'));
        (relaying, sends, letting, sees)
    }

    #[test]
    fn a_listener_sends_what_it_has_read() {
        let (relaying, sends, letting, sees) = holding(LISTENER);
        drop(sends);
        thread::sleep(Duration::from_millis(100));
        assert!(!relaying.is_finished());
        for _ in 0..3 {
            letting.send(()).unwrap();
        }
        assert_eq!(relaying.join().unwrap(), Ok(()));
        assert_eq!(sees.try_iter().collect::<Vec<_>>(), b"eld");
    }

    /// The other side takes a byte now and then, for longer in all than `-w`. A step may be
    /// nearly 2 s late.
    #[test]
    fn a_slow_transfer_is_not_idle() {
        let (relaying, sends, letting, sees) = holding(Ending {
            idle: Some(Duration::from_secs(3)),
            ..LISTENER
        });
        drop(sends);
        for _ in 0..3 {
            thread::sleep(Duration::from_millis(1100));
            assert!(!relaying.is_finished());
            letting.send(()).unwrap();
        }
        assert_eq!(relaying.join().unwrap(), Ok(()));
        assert_eq!(sees.try_iter().collect::<Vec<_>>(), b"eld");
    }

    /// Input that did not all go out is a failure, although the other side ended as usual.
    #[test]
    fn unsent_input_is_a_failure() {
        for ending in [CLIENT, LISTENER] {
            let (relaying, sends, letting, _) = holding(ending);
            drop(sends);
            // The connection takes no more.
            drop(letting);
            assert_eq!(
                relaying.join().unwrap(),
                Err("the connection ended before all input was sent".into())
            );
        }
    }

    /// Whatever the other direction waits for.
    #[test]
    fn relay_says_at_once_why_it_failed() {
        for ending in [CLIENT, LISTENER] {
            let (made, peer) = connection(None);
            let (keys, input) = typed();
            peer.sends
                .send(Err(ErrorKind::ConnectionReset.into()))
                .unwrap();
            assert_eq!(
                relay(made, input, Kept::default(), ending),
                Err("connection failed: Connection reset by peer".into())
            );
            drop(keys);

            let (made, peer) = connection(Some(ErrorKind::OutOfMemory));
            assert_eq!(
                relay(made, &b"x"[..], Kept::default(), ending),
                Err("cannot send: Cannot allocate memory".into())
            );
            drop(peer);

            let (made, peer) = connection(None);
            let (keys, input) = typed();
            keys.send(Err(ErrorKind::IsADirectory.into())).unwrap();
            assert_eq!(
                relay(made, input, Kept::default(), ending),
                Err("standard input: is a directory".into())
            );
            drop((peer, keys));
        }
    }

    /// Standard output that takes nothing, or fails when flushed.
    struct Full {
        writes: bool,
    }

    impl Write for Full {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if self.writes {
                Ok(bytes.len())
            } else {
                Err(ErrorKind::StorageFull.into())
            }
        }

        fn flush(&mut self) -> io::Result<()> {
            Err(ErrorKind::StorageFull.into())
        }
    }

    /// Although input and the other side go on.
    #[test]
    fn output_that_cannot_be_written_ends_the_relay() {
        for ending in [CLIENT, LISTENER] {
            for writes in [false, true] {
                let (made, peer) = connection(None);
                let (keys, input) = typed();
                peer.sends.send(Ok(b"x".to_vec())).unwrap();
                let ended = started(move || relay(made, input, Full { writes }, ending));
                assert_eq!(
                    ended.recv_timeout(LONG).expect("the relay goes on"),
                    Err("standard output: no space".into())
                );
                drop((peer, keys));
            }
        }
    }

    /// Telling the other side of the input's end can fail too. If that is only because the
    /// connection has ended, all input was sent and all is well.
    #[test]
    fn a_failed_shutdown_is_said() {
        for (kind, ended) in [
            (
                ErrorKind::OutOfMemory,
                Err("cannot send: Cannot allocate memory".into()),
            ),
            (ErrorKind::NotConnected, Ok(())),
        ] {
            let (sends, incoming) = typed();
            let (seen, sees) = mpsc::channel();
            let made = Connection {
                incoming: Box::new(incoming),
                outgoing: Box::new(FakeOutgoing {
                    seen,
                    fails: None,
                    shutdown_fails: Some(kind),
                }),
            };
            let ending = Ending {
                shutdown_at_eof: true,
                ..CLIENT
            };
            let relaying = started(move || relay(made, io::empty(), Kept::default(), ending));
            assert_eq!(sees.recv_timeout(LONG), Ok(Seen::Shutdown));
            // The failure ends it at once, though the other side has not ended.
            let sends = ended.is_err().then_some(sends);
            assert_eq!(
                relaying.recv_timeout(LONG).expect("the relay goes on"),
                ended
            );
            drop(sends);
        }
    }

    /// Sending that the connection refuses leaves it to the receiving side to say why.
    #[test]
    fn refused_sending_waits_for_the_reason() {
        let (made, peer) = connection(Some(ErrorKind::BrokenPipe));
        let relaying = thread::spawn(move || relay(made, &b"x"[..], Kept::default(), CLIENT));
        assert_eq!(peer.sees.recv_timeout(LONG).unwrap(), Seen::Lost);
        peer.sends
            .send(Err(ErrorKind::ConnectionReset.into()))
            .unwrap();
        assert_eq!(
            relaying.join().unwrap(),
            Err("connection failed: Connection reset by peer".into())
        );
    }

    /// Also while a client only waits for its input.
    #[test]
    fn relay_ends_when_idle() {
        let idle = Some(Duration::from_millis(50));
        for peer_ends in [false, true] {
            let (connection, Peer { sends, sees }) = connection(None);
            let (keys, input) = typed();
            let sends = (!peer_ends).then_some(sends);
            let ending = Ending { idle, ..CLIENT };
            assert_eq!(relay(connection, input, Kept::default(), ending), Ok(()));
            drop((sends, sees, keys));
        }
    }

    /// What is typed keeps a connection alive on which nothing arrives. The key may be 1.5 s
    /// late.
    #[test]
    fn relay_counts_input_as_activity() {
        const IDLE: Duration = Duration::from_secs(2);
        let (connection, peer) = connection(None);
        let (keys, input) = typed();
        let ending = Ending {
            idle: Some(IDLE),
            ..CLIENT
        };
        let start = Instant::now();
        let relaying = thread::spawn(move || relay(connection, input, Kept::default(), ending));
        thread::sleep(IDLE / 4);
        keys.send(Ok(b"x".to_vec())).unwrap();
        assert_eq!(relaying.join().unwrap(), Ok(()));
        assert!(start.elapsed() >= IDLE + IDLE / 4);
        drop((peer, keys));
    }

    #[test]
    fn time_left_runs_from_the_last_move() {
        let start = Instant::now();
        let progress = Progress {
            moved: start,
            holding: false,
            received: None,
            sent: None,
        };
        let limit = Duration::from_secs(5);
        let after = |s| progress.left(limit, start + Duration::from_secs(s));
        assert_eq!(after(0), Some(limit));
        assert_eq!(after(3), Some(Duration::from_secs(2)));
        assert_eq!(after(5), None);
        assert_eq!(after(9), None);
    }

    /// `std`'s socket, as the binary will have it.
    impl Outgoing for TcpStream {
        fn shutdown(&mut self) -> io::Result<()> {
            TcpStream::shutdown(self, Shutdown::Write)
        }
    }

    /// A connection over real sockets, and its other side.
    fn std_connection() -> (Connection, TcpStream) {
        let listener = TcpListener::bind((LOCAL, 0)).unwrap();
        let ours = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (theirs, _) = listener.accept().unwrap();
        let connection = Connection {
            incoming: Box::new(ours.try_clone().unwrap()),
            outgoing: Box::new(ours),
        };
        (connection, theirs)
    }

    /// More than the sockets' buffers hold.
    fn much() -> Vec<u8> {
        (0..8 << 20).map(|i: usize| (i / 7) as u8).collect()
    }

    /// Both ways at once: a relay that did one after the other would never end.
    #[test]
    fn relay_works_over_std_sockets() {
        let (connection, mut theirs) = std_connection();
        let echoing = thread::spawn(move || {
            io::copy(&mut theirs.try_clone().unwrap(), &mut theirs).unwrap();
        });
        let (input, out) = (io::Cursor::new(much()), Kept::default());
        let ending = Ending {
            shutdown_at_eof: true,
            ..CLIENT
        };
        assert_eq!(relay(connection, input, out.clone(), ending), Ok(()));
        assert!(out.bytes() == much());
        echoing.join().unwrap();
    }

    /// `nc -l -N PORT </dev/null >copy` there, `nc HOST PORT <file` here, with and without -N.
    #[test]
    fn a_half_closed_peer_gets_the_whole_input() {
        for shutdown_at_eof in [false, true] {
            let (connection, mut theirs) = std_connection();
            theirs.shutdown(Shutdown::Write).unwrap();
            let relaying = thread::spawn(move || {
                let ending = Ending {
                    shutdown_at_eof,
                    ..CLIENT
                };
                relay(connection, io::Cursor::new(much()), Kept::default(), ending)
            });
            // The relay has long seen the end before it can send the rest.
            thread::sleep(Duration::from_millis(100));
            let mut got = Vec::new();
            theirs.read_to_end(&mut got).unwrap();
            assert!(got == much(), "{} bytes", got.len());
            assert_eq!(relaying.join().unwrap(), Ok(()));
        }
    }

    // UDP.

    #[test]
    fn long_writes_are_several_datagrams() {
        let mut sent = Vec::new();
        let mut writer = DatagramWriter(|datagram: &[u8]| {
            sent.push(datagram.len());
            Ok(())
        });
        writer.write_all(&[7; 3000]).unwrap();
        writer.write_all(b"hi").unwrap();
        assert_eq!(sent, [1472, 1472, 56, 2]);
    }

    /// For want of room, one datagram is lost and the socket goes on; anything else is told.
    #[test]
    fn no_room_loses_one_datagram() {
        for kind in [ErrorKind::OutOfMemory, ErrorKind::ResourceBusy] {
            let mut results = vec![Err(kind), Ok(())].into_iter();
            let mut writer =
                DatagramWriter(|_: &[u8]| Ok(results.next().ok_or(ErrorKind::BrokenPipe)??));
            writer.write_all(b"lost").unwrap();
            writer.write_all(b"sent").unwrap();
            assert_eq!(
                writer.write_all(b"x").unwrap_err().kind(),
                ErrorKind::BrokenPipe
            );

            let peer = SocketAddrV4::new(LOCAL, 53);
            let mut results = vec![Err(kind), Ok((peer, b"next".to_vec()))].into_iter();
            let mut reader = DatagramReader::new(peer, Vec::new(), || {
                Ok(results.next().ok_or(ErrorKind::HostUnreachable)??)
            });
            let mut buf = [0; 4];
            assert_eq!(reader.read(&mut buf).unwrap(), 4);
            assert_eq!(
                reader.read(&mut buf).unwrap_err().kind(),
                ErrorKind::HostUnreachable
            );
        }
    }

    #[test]
    fn datagrams_read_as_the_peers_stream() {
        let peer = SocketAddrV4::new(Ipv4Addr::new(10, 0, 2, 2), 53);
        let other = SocketAddrV4::new(Ipv4Addr::new(10, 0, 2, 2), 54);
        let mut queued = vec![
            (other, b"not ours".to_vec()),
            (peer, Vec::new()),
            (peer, b"second".to_vec()),
        ]
        .into_iter();
        let mut reader = DatagramReader::new(peer, b"first".to_vec(), || {
            queued.next().ok_or(ErrorKind::ConnectionReset.into())
        });
        let mut buf = [0; 4];
        let mut read = |reader: &mut dyn Read| reader.read(&mut buf).map(|n| buf[..n].to_vec());
        assert_eq!(read(&mut reader).unwrap(), b"firs");
        assert_eq!(read(&mut reader).unwrap(), b"t");
        // Neither another's datagram nor an empty one reads as data or as the end.
        assert_eq!(read(&mut reader).unwrap(), b"seco");
        assert_eq!(read(&mut reader).unwrap(), b"nd");
        assert_eq!(
            read(&mut reader).unwrap_err().kind(),
            ErrorKind::ConnectionReset
        );
    }

    // The run.

    /// Answers each call from its script, and notes it.
    #[derive(Default)]
    struct FakeNetwork {
        names: Vec<(&'static str, Vec<Ipv4Addr>)>,
        /// What each `connect` ends with.
        connects: Vec<Option<ErrorKind>>,
        refuse_listen: Option<&'static str>,
        /// The other side ends its direction at once.
        peer_ends: bool,
        calls: Vec<String>,
        peers: Vec<Peer>,
    }

    impl FakeNetwork {
        fn made(&mut self) -> Connection {
            let (connection, mut peer) = connection(None);
            if self.peer_ends {
                // Its only sender goes.
                peer.sends = mpsc::channel().0;
            }
            self.peers.push(peer);
            connection
        }
    }

    impl Network for FakeNetwork {
        type Listener = ();

        fn resolve(&mut self, name: &str) -> io::Result<Vec<Ipv4Addr>> {
            let found = self.names.iter().find(|(n, _)| *n == name);
            found
                .map(|(_, addrs)| addrs.clone())
                .ok_or(ErrorKind::NotFound.into())
        }

        fn connect(
            &mut self,
            proto: Proto,
            to: SocketAddrV4,
            limit: Option<Duration>,
        ) -> io::Result<Connection> {
            self.calls
                .push(format!("connect {} {to} {limit:?}", proto.word()));
            match self.connects.remove(0) {
                Some(kind) => Err(kind.into()),
                None => Ok(self.made()),
            }
        }

        fn listen(
            &mut self,
            proto: Proto,
            at: SocketAddrV4,
            target: Option<&str>,
        ) -> io::Result<()> {
            self.calls
                .push(format!("listen {} {at} {target:?}", proto.word()));
            self.refuse_listen
                .map_or(Ok(()), |why| Err(io::Error::other(why)))
        }

        fn accept(&mut self, (): ()) -> io::Result<(SocketAddrV4, Connection)> {
            self.calls.push("accept".into());
            let connection = self.made();
            let peer = self.peers.pop().unwrap();
            peer.sends.send(Ok(b"hello\n".to_vec())).unwrap();
            Ok((
                SocketAddrV4::new(Ipv4Addr::new(10, 0, 2, 2), 5555),
                connection,
            ))
        }
    }

    /// Runs `nc line` with no input: the exit code, standard output and standard error.
    fn ran(line: &str, network: &mut FakeNetwork) -> (u8, String, String) {
        ran_with(line, network, io::empty())
    }

    fn ran_with(
        line: &str,
        network: &mut FakeNetwork,
        input: impl Read + Send + 'static,
    ) -> (u8, String, String) {
        let (out, mut said) = (Kept::default(), Vec::new());
        let options = options(line).unwrap();
        let code = run(&options, network, input, out.clone(), &mut said);
        let text = |bytes| String::from_utf8(bytes).unwrap();
        (code, text(out.bytes()), text(said))
    }

    /// [`ran_with`], which must end by itself although `input` may wait for ever.
    fn ends(
        line: &'static str,
        mut network: FakeNetwork,
        input: FakeIncoming,
    ) -> ((u8, String, String), FakeNetwork) {
        let result = started(move || {
            let ran = ran_with(line, &mut network, input);
            (ran, network)
        });
        result.recv_timeout(LONG).expect("nc goes on")
    }

    /// One connection, whose other side ends its direction at once or never.
    fn one(peer_ends: bool) -> FakeNetwork {
        FakeNetwork {
            connects: vec![None],
            peer_ends,
            ..FakeNetwork::default()
        }
    }

    const QUIET: (u8, String, String) = (0, String::new(), String::new());

    /// A client's input is still sent, also what is typed only after the other side's end.
    #[test]
    fn a_client_outlives_the_peers_end() {
        let (keys, input) = typed();
        let typing = thread::spawn(move || {
            // Long enough for a run that ends to have ended.
            thread::sleep(Duration::from_millis(200));
            keys.send(Ok(b"late\n".to_vec())).unwrap();
        });
        let (ran, network) = ends("10.0.2.2 80", one(true), input);
        assert_eq!(ran, QUIET);
        assert_eq!(
            network.peers[0].sees.try_recv(),
            Ok(Seen::Data(b"late\n".to_vec()))
        );
        typing.join().unwrap();
    }

    /// A listener does not wait for its input once the other side has ended.
    #[test]
    fn a_listener_ends_with_its_input_open() {
        let (keys, input) = typed();
        let (ran, _) = ends("-l 127.0.0.1 7000", FakeNetwork::default(), input);
        assert_eq!(ran, (0, "hello\n".into(), String::new()));
        drop(keys);
    }

    #[test]
    #[allow(non_snake_case)]
    fn only_N_tells_the_other_side_of_the_inputs_end() {
        for (line, told) in [("10.0.2.2 80", false), ("-N 10.0.2.2 80", true)] {
            let mut network = one(true);
            assert_eq!(ran_with(line, &mut network, &b"all"[..]), QUIET, "{line}");
            let sees = &network.peers[0].sees;
            assert_eq!(sees.recv(), Ok(Seen::Data(b"all".to_vec())), "{line}");
            let next = if told { Seen::Shutdown } else { Seen::Dropped };
            assert_eq!(sees.recv(), Ok(next), "{line}");
        }
    }

    /// `-w` ends a connection where nothing moves, which is no failure.
    #[test]
    fn w_ends_an_idle_run() {
        let (keys, input) = typed();
        let start = Instant::now();
        let (ran, network) = ends("-w 1 10.0.2.2 80", one(false), input);
        assert_eq!(ran, QUIET);
        assert!(start.elapsed() >= Duration::from_secs(1));
        drop((keys, network));
    }

    #[test]
    fn a_failed_run_says_why_and_exits_1() {
        let (keys, input) = typed();
        keys.send(Err(ErrorKind::IsADirectory.into())).unwrap();
        let (ran, _) = ends("10.0.2.2 80", one(false), input);
        let said = "nc: standard input: is a directory\n";
        assert_eq!(ran, (1, String::new(), said.into()));
    }

    #[test]
    fn zero_io_reports() {
        let open = || FakeNetwork {
            connects: vec![None],
            ..FakeNetwork::default()
        };
        let refused = || FakeNetwork {
            connects: vec![Some(ErrorKind::ConnectionRefused)],
            ..FakeNetwork::default()
        };
        let mut network = open();
        assert_eq!(
            ran("-z -v 127.0.0.1 80", &mut network),
            (
                0,
                String::new(),
                "Connection to 127.0.0.1 80 port [tcp/*] succeeded!\n".into()
            )
        );
        // Nothing was sent.
        assert_eq!(network.peers[0].sees.recv(), Ok(Seen::Dropped));
        assert_eq!(
            ran("-z -v 127.0.0.1 81", &mut refused()),
            (
                1,
                String::new(),
                "nc: connect to 127.0.0.1 port 81 (tcp) failed: Connection refused\n".into()
            )
        );
        // Without -v, as OpenBSD's: an open port is said, and one that is not only by the code.
        assert_eq!(
            ran("-z 127.0.0.1 80", &mut open()),
            (
                0,
                String::new(),
                "Connection to 127.0.0.1 80 port [tcp/*] succeeded!\n".into()
            )
        );
        assert_eq!(
            ran("-z 127.0.0.1 80", &mut refused()),
            (1, String::new(), String::new())
        );
    }

    #[test]
    fn a_failed_connection_is_said_without_v() {
        let mut network = FakeNetwork {
            connects: vec![Some(ErrorKind::TimedOut)],
            ..FakeNetwork::default()
        };
        assert_eq!(
            ran("-w 5 10.0.2.9 80", &mut network),
            (
                1,
                String::new(),
                "nc: connect to 10.0.2.9 port 80 (tcp) failed: Operation timed out\n".into()
            )
        );
        assert_eq!(network.calls, ["connect tcp 10.0.2.9:80 Some(5s)"]);
        assert_eq!(
            ran("nope.test 80", &mut FakeNetwork::default()).2,
            "nc: cannot resolve nope.test: Unknown host\n"
        );
    }

    #[test]
    fn each_address_of_a_name_is_tried() {
        let mut network = FakeNetwork {
            names: vec![(
                "web.test",
                vec![Ipv4Addr::new(10, 0, 2, 8), Ipv4Addr::new(10, 0, 2, 9)],
            )],
            connects: vec![Some(ErrorKind::HostUnreachable), None],
            ..FakeNetwork::default()
        };
        assert_eq!(
            ran("-z -v web.test 80", &mut network),
            (
                0,
                String::new(),
                "nc: connect to web.test (10.0.2.8) port 80 (tcp) failed: No route to host\n\
                 Connection to web.test (10.0.2.9) 80 port [tcp/*] succeeded!\n"
                    .into()
            )
        );
        assert_eq!(network.calls.len(), 2);
    }

    #[test]
    fn listening_takes_one_connection() {
        let mut network = FakeNetwork::default();
        assert_eq!(
            ran("-l -v 7000", &mut network),
            (
                0,
                "hello\n".into(),
                "Listening on 0.0.0.0 7000\nConnection received on 10.0.2.2 5555\n".into()
            )
        );
        assert_eq!(
            network.calls,
            ["listen tcp 0.0.0.0:7000 Some(\"tcp:7000\")", "accept"]
        );
        let mut network = FakeNetwork::default();
        assert_eq!(
            ran("-l -u 127.0.0.1 7000", &mut network),
            (0, "hello\n".into(), String::new())
        );
        assert_eq!(network.calls, ["listen udp 127.0.0.1:7000 None", "accept"]);
    }

    #[test]
    fn refused_permission_is_said_and_nothing_accepted() {
        let mut network = FakeNetwork {
            refuse_listen: Some("cancelled"),
            ..FakeNetwork::default()
        };
        assert_eq!(
            ran("-l 7000", &mut network),
            (
                1,
                String::new(),
                "nc: listen on 0.0.0.0 port 7000 (tcp) failed: cancelled\n".into()
            )
        );
        assert_eq!(network.calls.len(), 1);
    }

    #[test]
    fn missing_permission_says_why() {
        use sumi_proto::{BUSY, CANCELLED, NOT_FOUND, UNAVAILABLE, from_error};
        assert_eq!(
            not_permitted(from_error(sumi_abi::Error::AccessDenied)),
            "not allowed"
        );
        assert_eq!(not_permitted(CANCELLED), "cancelled");
        assert_eq!(not_permitted(BUSY), "privd is busy; try again");
        assert_eq!(
            not_permitted(UNAVAILABLE),
            "privd is not available, or it cannot reach the network service or show the admin box"
        );
        // `privd` is not in the program's view.
        assert_eq!(
            not_permitted(NOT_FOUND),
            "this program may not ask for a listen grant"
        );
    }
}
