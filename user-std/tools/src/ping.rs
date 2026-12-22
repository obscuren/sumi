//! `ping` (phase 11 spec §5.6): FreeBSD's, over `netd`'s echo sockets.
//!
//! - **Reading** the command line: [`parse`].
//! - **Texts**: BSD's lines ([`header`], [`reply_line`], [`Stats::summary`], [`failure`],
//!   [`unresolved`]).
//! - **What a run knows**: [`Report`], the requests still waiting for a reply and the
//!   [`Stats`]. It is what Ctrl+C needs to end a run from another thread, so [`run`] shares it
//!   behind a lock and never holds that while it waits.
//! - **The run** itself: [`run`], over [`Link`] (the network and its clock).
//! - **The echo socket**: [`Client`], over [`Service`], which is `netd` ([`Netd`]) on Sumi.
//!
//! How a reply is counted, as BSD counts it: every request is "transmitted", also one `netd`
//! refused; a reply after `-W` is "received" and timed but not shown ("out of wait time").
//! `netd` gives each request's reply once (NET8), so there are no duplicates to show; a reply
//! to nothing that waits is ignored.
//!
//! Exit codes, FreeBSD's: 0 a reply came, 2 none did, [`EXIT_USAGE`], [`EXIT_NO_HOST`]; and
//! [`EXIT_NO_SERVICE`] when the network service cannot be reached at the start.

use std::collections::VecDeque;
use std::net::Ipv4Addr;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use sumi_args::Usage;
use sumi_net::{EchoReply, Ipv4, NetError};
use sumi_proto::net::MAX_ECHO_PAYLOAD;

use crate::host_port::{Target, parse_target, whole};
use crate::{specs, system};

#[cfg(target_os = "sumi")]
pub use netd::Netd;

/// A wrong command line (`EX_USAGE`).
pub const EXIT_USAGE: u8 = 64;
/// The host's name has no address (`EX_NOHOST`).
pub const EXIT_NO_HOST: u8 = 68;
/// No network service to ask (`EX_UNAVAILABLE`).
pub const EXIT_NO_SERVICE: u8 = 69;

/// The ICMP header's bytes, which BSD counts in a reply's size.
const ICMP_HEADER: usize = 8;
/// The most requests kept waiting for a reply: what `netd` keeps for a socket
/// (`netd::echo::PENDING_MAX`). It gives no reply to an older one.
const AWAITED_MAX: usize = 64;

// Reading.

/// What the command line asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asked {
    pub target: Target,
    /// `-c`: how many requests, at least 1; `None` until stopped.
    pub count: Option<u64>,
    /// `-i`: the time from one request to the next.
    pub interval: Duration,
    /// `-W`: how long each reply is waited for.
    pub wait: Duration,
    /// `-s`: the bytes of data in a request.
    pub size: usize,
}

/// Reads `ping`'s arguments.
///
/// # Errors
///
/// [`Usage::Help`], or what is wrong with them.
pub fn parse(args: impl Iterator<Item = String>) -> Result<Asked, Usage> {
    let args = specs::PING.parse(args)?;
    let target = match args.operands.as_slice() {
        [target] => parse_target(target),
        [] => Err("missing host".into()),
        _ => Err("too many operands".into()),
    };
    let read = || -> Result<Asked, String> {
        Ok(Asked {
            count: args.value("c").map(parse_count).transpose()?,
            interval: args
                .value("i")
                .map_or(Ok(Duration::from_secs(1)), parse_interval)?,
            wait: args
                .value("W")
                .map_or(Ok(Duration::from_secs(10)), parse_wait)?,
            size: args.value("s").map_or(Ok(56), parse_size)?,
            target: target?,
        })
    };
    read().map_err(Usage::Error)
}

fn parse_count(text: &str) -> Result<u64, String> {
    whole(text)
        .filter(|&n| n > 0)
        .ok_or_else(|| format!("invalid count of packets to transmit: '{text}'"))
}

/// Seconds, with a fraction or without; no less than BSD allows anyone but root.
fn parse_interval(text: &str) -> Result<Duration, String> {
    let bad = || format!("invalid timing interval: '{text}'");
    // `sleep` reads the same numbers, but also units, which are not `ping`'s.
    if text.ends_with(|c: char| c.is_ascii_alphabetic()) {
        return Err(bad());
    }
    let interval = system::duration(text).map_err(|_| bad())?;
    if interval < Duration::from_secs(1) {
        return Err("-i: the interval is at least 1 second".into());
    }
    Ok(interval)
}

/// Whole milliseconds.
fn parse_wait(text: &str) -> Result<Duration, String> {
    whole::<u32>(text)
        .filter(|&ms| ms > 0)
        .map(|ms| Duration::from_millis(ms.into()))
        .ok_or_else(|| format!("invalid timing interval: '{text}'"))
}

fn parse_size(text: &str) -> Result<usize, String> {
    match whole(text) {
        Some(size) if size > MAX_ECHO_PAYLOAD => Err(format!(
            "packet size too large: {size} > {MAX_ECHO_PAYLOAD}"
        )),
        Some(size) => Ok(size),
        None => Err(format!("invalid packet size: '{text}'")),
    }
}

// Texts.

/// The first line of a run: `PING example.com (93.184.216.34): 56 data bytes`.
#[must_use]
pub fn header(target: &str, to: Ipv4, size: usize) -> String {
    format!("PING {target} ({}): {size} data bytes", Ipv4Addr::from(to))
}

/// `us` microseconds in milliseconds.
fn ms(us: impl Into<f64>) -> f64 {
    us.into() / 1000.0
}

/// A reply's line; `bytes` includes the ICMP header.
#[must_use]
pub fn reply_line(bytes: usize, from: Ipv4, seq: u16, rtt_us: u32) -> String {
    format!(
        "{bytes} bytes from {}: icmp_seq={seq} time={:.3} ms",
        Ipv4Addr::from(from),
        ms(rtt_us)
    )
}

/// What failed, by the name BSD's `ping` gives it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Call {
    /// Opening the socket.
    Socket,
    Send,
    Receive,
}

/// The line for a `call` that failed, or for the socket lost in it.
#[must_use]
pub fn failure(call: Call, e: &NetError) -> String {
    let why = match e {
        // `net0` has no address or is down, or the host is beyond a gateway there is none of.
        NetError::Unreachable => "No route to host".into(),
        NetError::Busy => "No buffer space available".into(),
        NetError::NoMemory => "Cannot allocate memory".into(),
        NetError::Invalid => "Invalid argument".into(),
        NetError::AccessDenied => "Permission denied".into(),
        // No call's own.
        NetError::Reset => return "ping: the network service went away".into(),
        NetError::Deadline => return "ping: the network service did not answer in time".into(),
        other => format!("{other:?}"),
    };
    let call = match call {
        Call::Socket => "socket",
        Call::Send => "sendto",
        Call::Receive => "recvmsg",
    };
    format!("ping: {call}: {why}")
}

/// The line for a name that gave no address: BSD's two reasons, that there is no such host
/// (a name that breaks the rules included) and that it could not be found out.
#[must_use]
pub fn unresolved(name: &str, e: &NetError) -> String {
    let why = match e {
        NetError::NotFound | NetError::Invalid => "Unknown host",
        _ => "Host name lookup failure",
    };
    format!("ping: cannot resolve {name}: {why}")
}

/// The counts and times of a run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    sent: u64,
    received: u64,
    /// Of `received`, those that came after `-W`.
    late: u64,
    min_us: u32,
    max_us: u32,
    sum_us: u64,
    /// The sum of the times' squares, for the deviation.
    squares: u128,
}

impl Stats {
    /// A request was sent, and is done with: answered after `rtt_us`, or `None` never.
    pub fn record(&mut self, rtt_us: Option<u32>) {
        self.sent += 1;
        let Some(rtt) = rtt_us else {
            return;
        };
        self.min_us = if self.received == 0 {
            rtt
        } else {
            self.min_us.min(rtt)
        };
        self.max_us = self.max_us.max(rtt);
        self.received += 1;
        self.sum_us += u64::from(rtt);
        self.squares += u128::from(rtt).pow(2);
    }

    /// A request answered after `rtt_us`, more than `-W`.
    pub fn record_late(&mut self, rtt_us: u32) {
        self.record(Some(rtt_us));
        self.late += 1;
    }

    /// BSD's closing lines, each ended; the times only if there are any.
    #[must_use]
    #[allow(clippy::cast_precision_loss)] // Counts and microseconds far below 2^53.
    pub fn summary(&self, target: &str) -> String {
        let mut s = format!(
            "--- {target} ping statistics ---\n\
             {} packets transmitted, {} packets received",
            self.sent, self.received
        );
        if self.sent > 0 {
            let lost = (self.sent - self.received) as f64 * 100.0 / self.sent as f64;
            s += &format!(", {lost:.1}% packet loss");
        }
        if self.late > 0 {
            s += &format!(", {} packets out of wait time", self.late);
        }
        s.push('\n');
        if self.received > 0 {
            let n = self.received as f64;
            let avg = self.sum_us as f64 / n;
            // Rounding can take the variance of equal times just below 0.
            let deviation = (self.squares as f64 / n - avg * avg).max(0.0).sqrt();
            s += &format!(
                "round-trip min/avg/max/stddev = {:.3}/{:.3}/{:.3}/{:.3} ms\n",
                ms(self.min_us),
                ms(avg),
                ms(self.max_us),
                ms(deviation)
            );
        }
        s
    }

    /// 0 with any reply, 2 with none.
    #[must_use]
    pub fn exit_code(&self) -> i32 {
        if self.received > 0 { 0 } else { 2 }
    }
}

// What a run knows.

/// Where a run's lines go, each as it comes.
pub trait Screen {
    /// A line on standard output.
    fn line(&mut self, text: &str);
    /// A line on standard error.
    fn complain(&mut self, text: &str);
}

/// A request waiting for its reply.
#[derive(Debug)]
struct Awaited {
    seq: u16,
    /// When its `-W` is over, on the [`Link`]'s clock; `None` until it is out.
    until: Option<u64>,
}

/// A run so far, and where it is shown (module docs).
#[derive(Debug)]
pub struct Report<S> {
    target: String,
    wait: Duration,
    stats: Stats,
    /// In the order they were sent, at most [`AWAITED_MAX`]; not in `stats` yet.
    awaited: VecDeque<Awaited>,
    screen: S,
}

impl<S: Screen> Report<S> {
    /// The report of a run of `asked` that has sent nothing yet.
    pub fn new(asked: &Asked, screen: S) -> Report<S> {
        Report {
            target: asked.target.label(),
            wait: asked.wait,
            stats: Stats::default(),
            awaited: VecDeque::new(),
            screen,
        }
    }

    /// The request `seq` is about to go out.
    fn sending(&mut self, seq: u16) {
        if self.awaited.len() == AWAITED_MAX {
            self.awaited.pop_front();
            self.stats.record(None);
        }
        self.awaited.push_back(Awaited { seq, until: None });
    }

    /// The last request is out; its reply is waited for until `until`.
    fn sent(&mut self, until: u64) {
        if let Some(last) = self.awaited.back_mut() {
            last.until = Some(until);
        }
    }

    /// Takes the request `seq` from those that wait: whether it was one.
    fn settle(&mut self, seq: u16) -> bool {
        let at = self.awaited.iter().position(|a| a.seq == seq);
        at.and_then(|at| self.awaited.remove(at)).is_some()
    }

    /// The request `seq` did not go out; `why` is the line that says so.
    fn unsent(&mut self, seq: u16, why: &str) {
        if self.settle(seq) {
            self.stats.record(None);
        }
        self.screen.complain(why);
    }

    /// `reply` came: shown if it is in time.
    fn reply(&mut self, reply: &EchoReply) {
        if !self.settle(reply.seq) {
            return;
        }
        if Duration::from_micros(reply.rtt_us.into()) > self.wait {
            self.stats.record_late(reply.rtt_us);
            return;
        }
        self.stats.record(Some(reply.rtt_us));
        self.screen.line(&reply_line(
            reply.payload.len() + ICMP_HEADER,
            reply.addr,
            reply.seq,
            reply.rtt_us,
        ));
    }

    /// The socket is lost: no request that waits is answered any more. `why` is the line that
    /// says so.
    fn lost(&mut self, why: &str) {
        self.give_up();
        self.screen.complain(why);
    }

    /// No request that waits will be answered any more.
    fn give_up(&mut self) {
        for _ in self.awaited.drain(..) {
            self.stats.record(None);
        }
    }

    /// When the last `-W` of the requests that wait is over; `None` if none waits.
    fn awaited_until(&self) -> Option<u64> {
        self.awaited.back().and_then(|a| a.until)
    }

    /// Ends the run, by itself or by Ctrl+C: shows the statistics and gives the exit code.
    pub fn finish(&mut self) -> i32 {
        self.give_up();
        self.screen.line("");
        for line in self.stats.summary(&self.target).lines() {
            self.screen.line(line);
        }
        self.stats.exit_code()
    }
}

/// The report behind `report`, also after a thread panicked with it: each change leaves it whole.
pub fn held<S>(report: &Mutex<Report<S>>) -> MutexGuard<'_, Report<S>> {
    report.lock().unwrap_or_else(PoisonError::into_inner)
}

// The run.

/// Why a request did not go out: the line for the person.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unsent {
    /// The socket stands, or there was none.
    Refused(String),
    /// The socket is lost, and every reply still on its way with it.
    Lost(String),
}

/// An echo socket to one host, and the clock its times are on (nanoseconds).
pub trait Link {
    fn now(&self) -> u64;

    /// Sends the request `seq`.
    ///
    /// # Errors
    ///
    /// Why it did not go out. The next one may.
    fn send(&mut self, seq: u16) -> Result<(), Unsent>;

    /// The next reply; `None` when `until` comes first.
    ///
    /// # Errors
    ///
    /// The socket is lost, and every reply still on its way with it: the line for the person,
    /// once. Until a `send` opens a new one, `recv` only waits.
    fn recv(&mut self, until: u64) -> Result<Option<EchoReply>, String>;
}

fn ns(time: Duration) -> u64 {
    u64::try_from(time.as_nanos()).unwrap_or(u64::MAX)
}

/// Sends what `asked` says to `to` and shows the replies, until `-c` requests are sent and each
/// is answered or its `-W` is over. The statistics are the caller's to show
/// ([`Report::finish`]).
pub fn run<S: Screen>(asked: &Asked, to: Ipv4, link: &mut impl Link, report: &Mutex<Report<S>>) {
    {
        let mut report = held(report);
        let line = header(&report.target, to, asked.size);
        report.screen.line(&line);
    }
    let (interval, wait) = (ns(asked.interval), ns(asked.wait));
    // `icmp_seq` is the count's low 16 bits: it starts over, as BSD's does.
    let mut seq: u16 = 0;
    let mut left = asked.count;
    loop {
        let now = link.now();
        held(report).sending(seq);
        let sent = link.send(seq);
        let mut noting = held(report);
        match sent {
            // From here, since `send` may take long: `netd` counts from when the request left.
            Ok(()) => noting.sent(link.now().saturating_add(wait)),
            Err(Unsent::Refused(why)) => noting.unsent(seq, &why),
            Err(Unsent::Lost(why)) => noting.lost(&why),
        }
        drop(noting);
        seq = seq.wrapping_add(1);
        left = left.map(|n| n - 1);
        if left == Some(0) {
            break;
        }
        // From this request's start, so one that took long is not followed by a burst.
        let next = now.saturating_add(interval);
        while receive(link, report, next) {}
    }
    loop {
        // Let go of before the wait.
        let until = held(report).awaited_until();
        // Also once that is over, for a reply that is here already.
        if !until.is_some_and(|until| receive(link, report, until)) {
            return;
        }
    }
}

/// Takes one reply, or the loss of the socket, into `report`: `false` when `until` came first.
fn receive<S: Screen>(link: &mut impl Link, report: &Mutex<Report<S>>, until: u64) -> bool {
    match link.recv(until) {
        Ok(Some(reply)) => held(report).reply(&reply),
        Ok(None) => return false,
        Err(why) => held(report).lost(&why),
    }
    true
}

// The echo socket.

/// Where a [`Client`] gets its echo sockets, and the clock: [`Netd`] on Sumi.
pub trait Service {
    type Socket;

    /// Opens a socket.
    ///
    /// # Errors
    ///
    /// The line that says why there is none.
    fn open(&self) -> Result<Self::Socket, String>;

    /// Sends the request `seq` with `payload` to `to`.
    ///
    /// # Errors
    ///
    /// Why it did not go out; [`NetError::Reset`] if the socket is lost.
    fn send(
        &self,
        socket: &mut Self::Socket,
        to: Ipv4,
        seq: u16,
        payload: &[u8],
    ) -> Result<(), NetError>;

    /// The next reply.
    ///
    /// # Errors
    ///
    /// [`NetError::Deadline`] when `until` comes first; anything else is the socket's end.
    fn recv(&self, socket: &mut Self::Socket, until: u64) -> Result<EchoReply, NetError>;

    fn now(&self) -> u64;

    fn sleep(&self, until: u64);
}

/// An echo socket to one host. When `netd` starts again the socket is gone; the next request
/// opens another.
pub struct Client<S: Service> {
    service: S,
    socket: Option<S::Socket>,
    to: Ipv4,
    payload: Vec<u8>,
}

impl<S: Service> Client<S> {
    /// Opens a socket for requests with `size` bytes of data.
    ///
    /// # Errors
    ///
    /// The line that says why there is none.
    pub fn open(service: S, size: usize) -> Result<Client<S>, String> {
        Ok(Client {
            socket: Some(service.open()?),
            service,
            to: [0; 4],
            // BSD's pattern: each byte its place's low 8 bits.
            payload: (0..size).map(|i| i as u8).collect(),
        })
    }

    /// Sends to `addr` from now on.
    pub fn aim_at(&mut self, addr: Ipv4) {
        self.to = addr;
    }
}

impl<S: Service> Link for Client<S> {
    fn now(&self) -> u64 {
        self.service.now()
    }

    fn send(&mut self, seq: u16) -> Result<(), Unsent> {
        let socket = match &mut self.socket {
            Some(socket) => socket,
            None => self
                .socket
                .insert(self.service.open().map_err(Unsent::Refused)?),
        };
        match self.service.send(socket, self.to, seq, &self.payload) {
            Ok(()) => Ok(()),
            Err(e @ NetError::Reset) => {
                self.socket = None;
                Err(Unsent::Lost(failure(Call::Send, &e)))
            }
            Err(e) => Err(Unsent::Refused(failure(Call::Send, &e))),
        }
    }

    fn recv(&mut self, until: u64) -> Result<Option<EchoReply>, String> {
        let Some(socket) = &mut self.socket else {
            self.service.sleep(until);
            return Ok(None);
        };
        match self.service.recv(socket, until) {
            Ok(reply) => Ok(Some(reply)),
            Err(NetError::Deadline) => Ok(None),
            Err(e) => {
                self.socket = None;
                Err(failure(Call::Receive, &e))
            }
        }
    }
}

/// `netd`'s echo sockets, through the program's view.
#[cfg(target_os = "sumi")]
mod netd {
    use std::time::Duration;

    use sumi_net::{Echo, EchoReply, Ipv4, Kernel, NetError, Sys, resolve};
    use sumi_proto::dns::TIMEOUT_DEFAULT_MS;
    use sumi_rt::{Handle, deadline_after, ns};

    use super::{Call, Client, Service, failure};
    use crate::sockets::{CALL_NS, net};

    /// The requests' id: a label `netd` puts back in the replies. A socket gets only its own.
    const ID: u16 = 1;

    pub struct Netd {
        view: Handle,
    }

    impl Netd {
        /// # Errors
        ///
        /// The line that says that the program has no namespace.
        pub fn new() -> Result<Netd, String> {
            let view = ns::root().ok_or("ping: no namespace")?;
            Ok(Netd { view })
        }
    }

    impl Client<Netd> {
        /// Sends to the first address of `name` from now on: that address.
        ///
        /// # Errors
        ///
        /// As [`resolve`].
        pub fn aim_at_name(&mut self, name: &str) -> Result<Ipv4, NetError> {
            let deadline = deadline_after(u64::from(TIMEOUT_DEFAULT_MS) * 1_000_000);
            let found = resolve(Sys, self.service.view, name, deadline)?;
            // An answer has at least one address (`Resolved`).
            let addr = *found.addrs.first().ok_or(NetError::NotFound)?;
            self.aim_at(addr);
            Ok(addr)
        }
    }

    impl Service for Netd {
        type Socket = Echo<Sys>;

        fn open(&self) -> Result<Echo<Sys>, String> {
            // The socket stands on its own channel; the connection is not needed after this.
            let net = net(self.view).map_err(|why| format!("ping: {why}"))?;
            Echo::open(&net, deadline_after(CALL_NS)).map_err(|e| failure(Call::Socket, &e))
        }

        fn send(
            &self,
            socket: &mut Echo<Sys>,
            to: Ipv4,
            seq: u16,
            payload: &[u8],
        ) -> Result<(), NetError> {
            socket.send(to, ID, seq, payload, deadline_after(CALL_NS))
        }

        fn recv(&self, socket: &mut Echo<Sys>, until: u64) -> Result<EchoReply, NetError> {
            socket.recv(until)
        }

        fn now(&self) -> u64 {
            Sys.clock_ns()
        }

        fn sleep(&self, until: u64) {
            std::thread::sleep(Duration::from_nanos(until.saturating_sub(self.now())));
        }
    }

    impl Drop for Netd {
        fn drop(&mut self) {
            Sys.close(self.view);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};

    use super::*;

    const HOST: Ipv4 = [10, 0, 2, 2];
    const MS: u64 = 1_000_000;

    fn asked(line: &str) -> Result<Asked, Usage> {
        parse(line.split_whitespace().map(String::from))
    }

    /// Why `line` is refused.
    fn refused(line: &str) -> String {
        match asked(line) {
            Err(Usage::Error(why)) => why,
            other => panic!("{line}: {other:?}"),
        }
    }

    #[test]
    fn reply_line_is_bsd_shaped() {
        assert_eq!(
            reply_line(64, HOST, 0, 512),
            "64 bytes from 10.0.2.2: icmp_seq=0 time=0.512 ms"
        );
        assert_eq!(
            reply_line(8, [127, 0, 0, 1], 65535, 1_234_005),
            "8 bytes from 127.0.0.1: icmp_seq=65535 time=1234.005 ms"
        );
    }

    #[test]
    fn summary_counts_and_times() {
        let mut stats = Stats::default();
        stats.record(Some(400));
        stats.record(None);
        stats.record(Some(600));
        assert_eq!(
            stats.summary("10.0.2.2"),
            "--- 10.0.2.2 ping statistics ---\n\
             3 packets transmitted, 2 packets received, 33.3% packet loss\n\
             round-trip min/avg/max/stddev = 0.400/0.500/0.600/0.100 ms\n"
        );
        assert_eq!(stats.exit_code(), 0);
    }

    #[test]
    fn summary_with_no_replies() {
        let mut stats = Stats::default();
        stats.record(None);
        stats.record(None);
        assert_eq!(
            stats.summary("example.com"),
            "--- example.com ping statistics ---\n\
             2 packets transmitted, 0 packets received, 100.0% packet loss\n"
        );
        assert_eq!(stats.exit_code(), 2);
        // Stopped before the first request: no loss to speak of.
        assert_eq!(
            Stats::default().summary("h"),
            "--- h ping statistics ---\n0 packets transmitted, 0 packets received\n"
        );
        assert_eq!(Stats::default().exit_code(), 2);
    }

    /// As BSD counts it: received, timed, and named as late.
    #[test]
    fn summary_names_late_replies() {
        let mut stats = Stats::default();
        stats.record(Some(1000));
        stats.record_late(3000);
        assert_eq!(
            stats.summary("h"),
            "--- h ping statistics ---\n\
             2 packets transmitted, 2 packets received, 0.0% packet loss, \
             1 packets out of wait time\n\
             round-trip min/avg/max/stddev = 1.000/2.000/3.000/1.000 ms\n"
        );
    }

    #[test]
    fn failures_have_bsds_words() {
        use Call::{Receive, Send, Socket};
        for (call, e, words) in [
            (
                Send,
                NetError::Unreachable,
                "ping: sendto: No route to host",
            ),
            (
                Send,
                NetError::Busy,
                "ping: sendto: No buffer space available",
            ),
            (Send, NetError::Invalid, "ping: sendto: Invalid argument"),
            (
                Socket,
                NetError::NoMemory,
                "ping: socket: Cannot allocate memory",
            ),
            (
                Receive,
                NetError::Unreachable,
                "ping: recvmsg: No route to host",
            ),
        ] {
            assert_eq!(failure(call, &e), words);
        }
        // Whatever was asked of it.
        for call in [Socket, Send, Receive] {
            assert_eq!(
                failure(call, &NetError::Reset),
                "ping: the network service went away"
            );
        }
        for e in [NetError::NotFound, NetError::Invalid] {
            assert_eq!(
                unresolved("nope.test", &e),
                "ping: cannot resolve nope.test: Unknown host"
            );
        }
        for e in [
            NetError::TimedOut,
            NetError::Deadline,
            NetError::Unreachable,
        ] {
            assert_eq!(
                unresolved("nope.test", &e),
                "ping: cannot resolve nope.test: Host name lookup failure"
            );
        }
    }

    #[test]
    fn ping_flags() {
        let plain = Asked {
            target: Target::Addr(HOST),
            count: None,
            interval: Duration::from_secs(1),
            wait: Duration::from_secs(10),
            size: 56,
        };
        assert_eq!(asked("10.0.2.2").unwrap(), plain);
        assert_eq!(
            asked("-c 3 -i 1.5 -W 250 -s 0 example.com").unwrap(),
            Asked {
                target: Target::Name("example.com".into()),
                count: Some(3),
                interval: Duration::from_millis(1500),
                wait: Duration::from_millis(250),
                size: 0,
            }
        );
        assert_eq!(asked("-s 1472 10.0.2.2").unwrap().size, 1472);
        for (line, why) in [
            ("-c 0 h", "invalid count of packets to transmit: '0'"),
            ("-c x h", "invalid count of packets to transmit: 'x'"),
            ("-c -1 h", "invalid count of packets to transmit: '-1'"),
            ("-c +1 h", "invalid count of packets to transmit: '+1'"),
            ("-i 0.9 h", "-i: the interval is at least 1 second"),
            ("-i 0 h", "-i: the interval is at least 1 second"),
            // `sleep`'s units are not ping's.
            ("-i 1m h", "invalid timing interval: '1m'"),
            ("-i inf h", "invalid timing interval: 'inf'"),
            ("-W 0 h", "invalid timing interval: '0'"),
            ("-W 0.5 h", "invalid timing interval: '0.5'"),
            ("-W 4294967296 h", "invalid timing interval: '4294967296'"),
            ("-s x h", "invalid packet size: 'x'"),
            ("-s 1473 h", "packet size too large: 1473 > 1472"),
            ("-f h", "unknown option -f"),
            ("-t 5 h", "unknown option -t"),
            ("", "missing host"),
            ("a b", "too many operands"),
        ] {
            assert_eq!(refused(line), why, "{line}");
        }
        assert_eq!(asked("--help"), Err(Usage::Help));
    }

    /// Digits and dots are an address, never a name to look up: a wrong one is refused with
    /// the reason (Review Focus 4). Loopback may be pinged.
    #[test]
    fn target_is_an_address_or_a_name() {
        assert_eq!(
            asked("127.0.0.1").unwrap().target,
            Target::Addr([127, 0, 0, 1])
        );
        for name in ["example.com", "1.example.com", "localhost", "10.0.2.x"] {
            assert_eq!(asked(name).unwrap().target, Target::Name(name.into()));
        }
        for bad in ["10.0.2.300", "010.0.2.2", "10.0.2", "224.0.0.1", "0.0.0.0"] {
            assert!(refused(bad).starts_with(&format!("{bad}: ")), "{bad}");
        }
    }

    /// What becomes of one request in a [`Fake`] network.
    enum Fate {
        /// Answered after so many milliseconds.
        After(u64),
        /// Answered twice, at the same time.
        Twice(u64),
        Never,
        Refused(NetError),
        /// `netd` goes away so many milliseconds later, with every reply still on its way.
        Gone(u64),
        /// `netd` is found gone when this is sent.
        LostAtSend,
    }

    enum Event {
        Reply(EchoReply),
        Gone,
    }

    /// A network with a clock of its own, which only waiting moves.
    struct Fake {
        now: u64,
        fates: std::vec::IntoIter<Fate>,
        events: Vec<(u64, Event)>,
        /// When each request was sent, and its number.
        sent: Vec<(u64, u16)>,
        /// How long each `send` takes to return, the request leaving at its end.
        send_takes: u64,
        /// How long the run is busy with each reply.
        reply_takes: u64,
    }

    impl Fake {
        fn new(fates: Vec<Fate>) -> Fake {
            Fake {
                now: 5 * MS,
                fates: fates.into_iter(),
                events: Vec::new(),
                sent: Vec::new(),
                send_takes: 0,
                reply_takes: 0,
            }
        }

        fn answer(&mut self, seq: u16, ms: u64) {
            let reply = EchoReply {
                addr: HOST,
                id: 1,
                seq,
                payload: vec![0; 56],
                rtt_us: u32::try_from(ms * 1000).unwrap(),
            };
            self.events.push((self.now + ms * MS, Event::Reply(reply)));
        }
    }

    impl Link for Fake {
        fn now(&self) -> u64 {
            self.now
        }

        fn send(&mut self, seq: u16) -> Result<(), Unsent> {
            self.sent.push((self.now, seq));
            self.now += self.send_takes;
            match self.fates.next().expect("a fate for each request") {
                Fate::After(ms) => self.answer(seq, ms),
                Fate::Twice(ms) => {
                    self.answer(seq, ms);
                    self.answer(seq, ms);
                }
                Fate::Never => {}
                Fate::Refused(e) => return Err(Unsent::Refused(failure(Call::Send, &e))),
                Fate::LostAtSend => {
                    self.events.clear();
                    return Err(Unsent::Lost(failure(Call::Send, &NetError::Reset)));
                }
                Fate::Gone(ms) => self.events.push((self.now + ms * MS, Event::Gone)),
            }
            Ok(())
        }

        fn recv(&mut self, until: u64) -> Result<Option<EchoReply>, String> {
            let first = (0..self.events.len())
                .filter(|&i| self.events[i].0 <= until)
                .min_by_key(|&i| self.events[i].0);
            let Some(first) = first else {
                self.now = self.now.max(until);
                return Ok(None);
            };
            let (at, event) = self.events.remove(first);
            self.now = self.now.max(at);
            match event {
                Event::Reply(reply) => {
                    self.now += self.reply_takes;
                    Ok(Some(reply))
                }
                Event::Gone => {
                    self.events.clear();
                    Err(failure(Call::Receive, &NetError::Reset))
                }
            }
        }
    }

    /// The lines printed, standard error's after `! `.
    #[derive(Default)]
    struct Lines(Vec<String>);

    impl Screen for Lines {
        fn line(&mut self, text: &str) {
            self.0.push(text.into());
        }

        fn complain(&mut self, text: &str) {
            self.0.push(format!("! {text}"));
        }
    }

    /// Runs `ping line 10.0.2.2` over `fates` to its end: what it printed after the header,
    /// its exit code, and the network.
    fn ping(line: &str, fates: Vec<Fate>) -> (Vec<String>, i32, Fake) {
        ping_over(line, Fake::new(fates))
    }

    fn ping_over(line: &str, mut link: Fake) -> (Vec<String>, i32, Fake) {
        let asked = asked(&format!("{line} 10.0.2.2")).unwrap();
        let report = Mutex::new(Report::new(&asked, Lines::default()));
        run(&asked, HOST, &mut link, &report);
        let mut report = report.into_inner().unwrap();
        let code = report.finish();
        let mut lines = report.screen.0;
        assert_eq!(lines.remove(0), "PING 10.0.2.2 (10.0.2.2): 56 data bytes");
        (lines, code, link)
    }

    #[test]
    fn run_sends_one_a_second_and_ends_with_the_last_reply() {
        let (lines, code, link) =
            ping("-c 3", vec![Fate::After(1), Fate::After(3), Fate::After(2)]);
        assert_eq!(
            lines,
            [
                "64 bytes from 10.0.2.2: icmp_seq=0 time=1.000 ms",
                "64 bytes from 10.0.2.2: icmp_seq=1 time=3.000 ms",
                "64 bytes from 10.0.2.2: icmp_seq=2 time=2.000 ms",
                "",
                "--- 10.0.2.2 ping statistics ---",
                "3 packets transmitted, 3 packets received, 0.0% packet loss",
                "round-trip min/avg/max/stddev = 1.000/2.000/3.000/0.816 ms",
            ]
        );
        assert_eq!(code, 0);
        assert_eq!(
            link.sent,
            [(5 * MS, 0), (1005 * MS, 1), (2005 * MS, 2)],
            "one a second"
        );
        assert_eq!(link.now, 2007 * MS, "nothing is waited for after the last");
    }

    /// Review Focus 5: each request waits `-W`, the last one too; then the summary and 2.
    #[test]
    fn run_waits_w_for_a_silent_host() {
        let (lines, code, link) = ping("-c 2 -W 3000", vec![Fate::Never, Fate::Never]);
        assert_eq!(
            lines,
            [
                "",
                "--- 10.0.2.2 ping statistics ---",
                "2 packets transmitted, 0 packets received, 100.0% packet loss",
            ]
        );
        assert_eq!(code, 2);
        assert_eq!(link.now, 4005 * MS);
    }

    /// The last reply came, but an earlier request still has some of its `-W` left; once that
    /// is over nothing more is waited for.
    #[test]
    fn run_waits_for_an_earlier_request_to_its_own_end() {
        let (_, _, link) = ping("-c 2 -W 3000", vec![Fate::Never, Fate::After(1)]);
        assert_eq!(link.now, 3005 * MS);
        let (_, _, link) = ping("-c 2 -W 500", vec![Fate::Never, Fate::After(1)]);
        assert_eq!(link.now, 1006 * MS);
    }

    /// A refused request is said, counts as sent (as BSD counts it), and the run goes on.
    #[test]
    fn run_goes_on_after_no_route() {
        let (lines, code, link) = ping(
            "-c 2",
            vec![Fate::Refused(NetError::Unreachable), Fate::After(1)],
        );
        assert_eq!(
            lines[..2],
            [
                "! ping: sendto: No route to host",
                "64 bytes from 10.0.2.2: icmp_seq=1 time=1.000 ms",
            ]
        );
        assert_eq!(
            lines[4],
            "2 packets transmitted, 1 packets received, 50.0% packet loss"
        );
        assert_eq!(code, 0);
        assert_eq!(link.sent[1], (1005 * MS, 1));
        // With no route at all there is nothing to wait for after the last request.
        let refused = || Fate::Refused(NetError::Unreachable);
        let (_, code, link) = ping("-c 2", vec![refused(), refused()]);
        assert_eq!((code, link.now), (2, 1005 * MS));
    }

    /// `netd` starts again: what was on its way is lost, and the numbers go on.
    #[test]
    fn run_outlives_netd() {
        let (lines, code, _) = ping("-c 3", vec![Fate::After(1), Fate::Gone(10), Fate::After(1)]);
        assert_eq!(
            lines[1..3],
            [
                "! ping: the network service went away",
                "64 bytes from 10.0.2.2: icmp_seq=2 time=1.000 ms",
            ]
        );
        assert_eq!(
            lines[5],
            "3 packets transmitted, 2 packets received, 33.3% packet loss"
        );
        assert_eq!(code, 0);
        // Gone after the last request: nothing is left to wait for.
        let (_, code, link) = ping("-c 1", vec![Fate::Gone(10)]);
        assert_eq!((code, link.now), (2, 15 * MS));
    }

    /// The loss of the socket is met by a `send`: the requests before it are given up too, and
    /// the run does not wait for them.
    #[test]
    fn a_socket_lost_at_send_takes_the_earlier_requests() {
        let (lines, code, link) = ping("-c 2", vec![Fate::After(1500), Fate::LostAtSend]);
        assert_eq!(
            lines,
            [
                "! ping: the network service went away",
                "",
                "--- 10.0.2.2 ping statistics ---",
                "2 packets transmitted, 0 packets received, 100.0% packet loss",
            ]
        );
        assert_eq!((code, link.now), (2, 1005 * MS));
    }

    /// `netd` as [`Client`] meets it: its sockets are numbered, and each call is noted.
    #[derive(Default)]
    struct FakeNetd {
        opened: Cell<u32>,
        calls: RefCell<Vec<String>>,
        /// What the next calls end with; `Ok` once there are no more.
        opens: RefCell<VecDeque<String>>,
        sends: RefCell<VecDeque<NetError>>,
        recvs: RefCell<VecDeque<NetError>>,
    }

    impl FakeNetd {
        fn note(&self, call: String) {
            self.calls.borrow_mut().push(call);
        }
    }

    impl Service for &FakeNetd {
        type Socket = u32;

        fn open(&self) -> Result<u32, String> {
            if let Some(why) = self.opens.borrow_mut().pop_front() {
                return Err(why);
            }
            self.opened.set(self.opened.get() + 1);
            Ok(self.opened.get())
        }

        fn send(
            &self,
            socket: &mut u32,
            to: Ipv4,
            seq: u16,
            payload: &[u8],
        ) -> Result<(), NetError> {
            let to = Ipv4Addr::from(to);
            self.note(format!("{socket}: send {seq} to {to} {payload:?}"));
            self.sends.borrow_mut().pop_front().map_or(Ok(()), Err)
        }

        fn recv(&self, socket: &mut u32, _: u64) -> Result<EchoReply, NetError> {
            self.note(format!("{socket}: recv"));
            Err(self
                .recvs
                .borrow_mut()
                .pop_front()
                .unwrap_or(NetError::Deadline))
        }

        fn now(&self) -> u64 {
            0
        }

        fn sleep(&self, until: u64) {
            self.note(format!("sleep {until}"));
        }
    }

    /// The socket is gone with `netd`, whichever call finds it out: only waiting is left until
    /// the next request, which opens another. A mere refusal keeps the socket.
    #[test]
    fn the_client_opens_a_new_socket_after_a_reset() {
        let gone = || "ping: the network service went away".to_string();
        let netd = FakeNetd::default();
        let mut client = Client::open(&netd, 2).unwrap();
        client.aim_at(HOST);
        netd.sends.replace([NetError::Busy, NetError::Reset].into());
        let busy = "ping: sendto: No buffer space available".into();
        assert_eq!(client.send(0), Err(Unsent::Refused(busy)));
        assert_eq!(client.send(1), Err(Unsent::Lost(gone())));
        assert_eq!(client.recv(7), Ok(None));
        // `netd` is not back yet, and then it is.
        netd.opens.replace(["ping: not yet".into()].into());
        assert_eq!(client.send(2), Err(Unsent::Refused("ping: not yet".into())));
        assert_eq!(client.send(3), Ok(()));
        assert_eq!(client.recv(8), Ok(None));
        netd.recvs.replace([NetError::Reset].into());
        assert_eq!(client.recv(9), Err(gone()));
        assert_eq!(client.send(4), Ok(()));
        assert_eq!(
            *netd.calls.borrow(),
            [
                "1: send 0 to 10.0.2.2 [0, 1]",
                "1: send 1 to 10.0.2.2 [0, 1]",
                "sleep 7",
                "2: send 3 to 10.0.2.2 [0, 1]",
                "2: recv",
                "2: recv",
                "3: send 4 to 10.0.2.2 [0, 1]",
            ]
        );
    }

    /// A reply after `-W` is not shown but counts, as BSD's does.
    #[test]
    fn late_reply_counts_unseen() {
        let (lines, code, _) = ping("-c 2 -W 500", vec![Fate::After(700), Fate::After(1)]);
        assert_eq!(
            lines[..4],
            [
                "64 bytes from 10.0.2.2: icmp_seq=1 time=1.000 ms",
                "",
                "--- 10.0.2.2 ping statistics ---",
                "2 packets transmitted, 2 packets received, 0.0% packet loss, \
                 1 packets out of wait time",
            ]
        );
        assert_eq!(code, 0);
        // Exactly `-W` is in time.
        let (lines, ..) = ping("-c 1 -W 500", vec![Fate::After(500)]);
        assert_eq!(
            lines[0],
            "64 bytes from 10.0.2.2: icmp_seq=0 time=500.000 ms"
        );
    }

    /// `-W` runs from when the request is out, so a slow `send` takes nothing from it: the reply
    /// is in time by its own clock and is shown.
    #[test]
    fn a_slow_send_does_not_use_up_w() {
        for (send_takes, rtt) in [(300, 400), (600, 1), (600, 500)] {
            let link = Fake {
                send_takes: send_takes * MS,
                ..Fake::new(vec![Fate::After(rtt)])
            };
            let (lines, code, _) = ping_over("-c 1 -W 500", link);
            let shown = format!("64 bytes from 10.0.2.2: icmp_seq=0 time={rtt}.000 ms");
            assert_eq!((&lines[0], code), (&shown, 0), "{send_takes}");
        }
    }

    /// The last reply came in time, while the run was busy with another until its `-W` was over.
    #[test]
    fn a_reply_that_is_here_already_is_not_lost() {
        let link = Fake {
            reply_takes: 200 * MS,
            ..Fake::new(vec![Fate::After(1400), Fate::After(410)])
        };
        let (lines, ..) = ping_over("-c 2 -W 500", link);
        assert_eq!(
            lines[0],
            "64 bytes from 10.0.2.2: icmp_seq=1 time=410.000 ms"
        );
    }

    /// Each reply goes to its own request, whatever the order; a second one changes nothing.
    #[test]
    fn replies_out_of_order_and_twice() {
        let (lines, ..) = ping("-c 2", vec![Fate::After(1500), Fate::Twice(100)]);
        assert_eq!(
            lines[..2],
            [
                "64 bytes from 10.0.2.2: icmp_seq=1 time=100.000 ms",
                "64 bytes from 10.0.2.2: icmp_seq=0 time=1500.000 ms",
            ]
        );
        assert_eq!(
            lines[4],
            "2 packets transmitted, 2 packets received, 0.0% packet loss"
        );
    }

    /// `icmp_seq` starts over at 65536, and the count goes on.
    #[test]
    fn seq_wraps_and_the_count_does_not() {
        let fates = (0..65_538).map(|_| Fate::After(1)).collect();
        let (lines, _, link) = ping("-c 65538", fates);
        assert_eq!(link.sent[65_535].1, 65_535);
        assert_eq!(link.sent[65_536].1, 0);
        assert_eq!(
            lines[65_537],
            "64 bytes from 10.0.2.2: icmp_seq=1 time=1.000 ms"
        );
        assert_eq!(
            lines[65_540],
            "65538 packets transmitted, 65538 packets received, 0.0% packet loss"
        );
    }

    /// Ctrl+C: what is still on its way was sent and has no reply. The requests kept are
    /// bounded, so a run without `-c` against a silent host does not grow, and none is lost
    /// from the count.
    #[test]
    fn finish_counts_what_is_still_on_its_way() {
        let mut report = Report::new(&asked("10.0.2.2").unwrap(), Lines::default());
        for seq in 0..100 {
            report.sending(seq);
            report.sent(u64::from(seq));
        }
        assert_eq!(report.awaited.len(), AWAITED_MAX);
        assert_eq!(report.finish(), 2);
        assert_eq!(
            report.screen.0[2],
            "100 packets transmitted, 0 packets received, 100.0% packet loss"
        );
    }
}
