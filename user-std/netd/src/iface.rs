//! The interfaces (phase 11 spec §5.2): `lo` (127.0.0.1/8 over smoltcp's loopback device) and
//! `net0` over the frame device ([`NetDevice`]), each its own smoltcp interface with its own
//! socket set, so nothing bound to one is reached through the other.
//!
//! - **`net0`** exists once the device first answered its handshake (its MAC is known). It is
//!   kept across driver restarts with its sockets and addresses (invariant NET7): only the
//!   device starts over, with a fresh pool.
//! - **Addresses** ([`Addressing`]): `static` from `/etc/net.conf` at once; `dhcp` from
//!   smoltcp's DHCPv4 client, with a written fallback applied after [`FALLBACK_AFTER_NS`]
//!   without a lease and kept until a lease comes. A lease that is lost removes its address,
//!   gateway and DNS servers (and starts the fallback's wait again). With `dhcp dns D …` the
//!   line's DNS servers stand in for a lease's, and are shown from the moment the setting
//!   applies, before any lease ([`Addressing::dns`]); once the fallback applies, its own.
//! - **Driver restarts** are counted ([`Iface::driver_restarts`]): each time a driver brings
//!   `net0` up again after the first.
//! - **Leases are untrusted.** A lease is applied only if its address, and its gateway if it
//!   names one, are a host's (`conf`'s rule: not 0/8, 127/8 or 224/3); otherwise it is logged
//!   and ignored. A DNS server outside `conf`'s DNS rule (0/8, 224/3) is logged and left out.
//!   So `net0` never holds a loopback address, and since `any_ip` is never set it takes no
//!   packet for 127.0.0.0/8: loopback is `lo`'s alone.
//! - **Who may bind** ([`crate::access::may_bind`]) is decided over [`Stack::frame_addrs`]:
//!   the frame devices' addresses, never `lo`'s.
//! - **Changes** (`Configure`, [`crate::configure`]): [`Stack::reconfigure`] replaces `net0`'s
//!   setting and starts its addressing over; [`Stack::set_down`] takes `net0` down (no
//!   address, no route, no DHCP; its sockets stay) or up again; a `net0` marked `down` in
//!   `/etc/net.conf` starts so ([`Stack::new`]); [`Stack::renew_lease`] (`Renew`) starts the
//!   DHCP client over. One DHCP client is made with
//!   `net0` and kept for its life, parked outside the socket set while it is not used.
//!
//! - **Loopback** ([`LoopDev`]): `lo`'s frames go round a queue `netd` can see, so a turn
//!   polls `lo` until the queue is empty (at most [`LO_ROUNDS`] times; past that,
//!   [`Stack::poll_at`] asks for the next turn at once). A frame `lo` sends is never left
//!   waiting for an unrelated wake, so loopback TCP does not stall (Task 6 review).
//! - **Own addresses** (ruling R7, invariant NET10): traffic to one of `net0`'s addresses is
//!   delivered through `lo`, as other systems do, never sent on the wire. [`Stack::route`]
//!   picks `lo` for it, and `lo` holds `net0`'s applied addresses as `/32`s beside
//!   127.0.0.1/8 while they apply (`Stack::sync_lo_addrs`, the one place they are kept in
//!   step). A socket bound to `net0`'s address sits in both socket sets
//!   ([`crate::tcp::Listener::serves`]). Who may bind is unchanged: still decided over
//!   [`Stack::frame_addrs`], so `lo` holding the address makes it no loopback address.
//! - **Sockets** live in each interface's socket set ([`Which`]); `crate::sockets` adds and
//!   removes them through [`Stack::parts`] and [`Stack::sockets`].
//!
//! Log lines are kept for the program ([`Stack::take_log`]).

use std::collections::VecDeque;

use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::phy::{self, ChecksumCapabilities, DeviceCapabilities, Medium};
use smoltcp::socket::dhcpv4;
use smoltcp::time::Instant;
use smoltcp::wire::{DhcpRepr, EthernetAddress, HardwareAddress, IpCidr, Ipv4Address, Ipv4Cidr};
use sumi_abi::{Error, Handle};
use sumi_proto::net::Iface;

use crate::Ipv4;
use crate::conf::{IfaceConf, NetConf, Static, dns_address, host_address};
use crate::device::{NetDevice, Note};
use crate::sys::Sys;

/// How long DHCP may go unanswered before a written fallback is applied.
pub const FALLBACK_AFTER_NS: u64 = 10_000_000_000;
/// The frame device's interface.
pub const NET0: &str = "net0";
/// The loopback interface.
pub const LO: &str = "lo";
/// `lo`'s (made-up, locally administered) Ethernet address: `lo`'s device carries Ethernet
/// frames, since `netd` builds smoltcp without `medium-ip`. `Status` shows it.
pub const LO_MAC: [u8; 6] = [0x02, 0, 0, 0, 0, 0x01];
/// The most times one turn polls `lo` while its queue holds frames.
pub const LO_ROUNDS: usize = 16;
/// The bytes kept of the last DHCP packet, to read its lease time.
const DHCP_PACKET_MAX: usize = 1500;
/// The most lines about the driver's trouble logged per [`TROUBLE_WINDOW_NS`]; the rest are
/// counted and summed up in one line when the next window starts, so a driver that misbehaves
/// in a loop cannot flood the log.
pub const TROUBLE_LOG_MAX: u32 = 8;
/// How long after a first refusal (`Stack::take_refused`) `/dev/net0` is opened again; it
/// doubles with each refusal in a row, up to [`REFUSED_REOPEN_MAX_NS`].
pub const REFUSED_REOPEN_NS: u64 = 1_000_000_000;
/// The longest pause between opens of a driver that keeps refusing.
pub const REFUSED_REOPEN_MAX_NS: u64 = 32 * REFUSED_REOPEN_NS;
pub const TROUBLE_WINDOW_NS: u64 = 10_000_000_000;
const NS_PER_S: u64 = 1_000_000_000;

fn instant(ns: u64) -> Instant {
    Instant::from_micros(i64::try_from(ns / 1000).unwrap_or(i64::MAX))
}

fn ns(at: Instant) -> u64 {
    u64::try_from(at.total_micros())
        .unwrap_or(0)
        .saturating_mul(1000)
}

/// `a.b.c.d`.
pub fn dotted(a: Ipv4) -> String {
    format!("{}.{}.{}.{}", a[0], a[1], a[2], a[3])
}

fn mac_text(m: [u8; 6]) -> String {
    format!(
        "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        m[0], m[1], m[2], m[3], m[4], m[5]
    )
}

/// What a DHCP server offered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lease {
    pub addr: Ipv4,
    pub prefix: u8,
    pub gateway: Option<Ipv4>,
    pub dns: Vec<Ipv4>,
    /// The lease time the server gave, in seconds (0 if it gave none).
    pub lease_s: u32,
}

/// Checks a lease (module docs, "Leases are untrusted"): `Err` why it is refused, or the DNS
/// servers left out of it.
pub fn check_lease(lease: &mut Lease) -> Result<Vec<Ipv4>, &'static str> {
    if !host_address(lease.addr) || lease.prefix > 32 {
        return Err("not a host's address");
    }
    if lease.gateway.is_some_and(|g| !host_address(g)) {
        return Err("the gateway is not a host's address");
    }
    let dropped = lease
        .dns
        .iter()
        .copied()
        .filter(|&d| !dns_address(d))
        .collect();
    lease.dns.retain(|&d| dns_address(d));
    lease.dns.truncate(crate::conf::DNS_MAX);
    Ok(dropped)
}

/// Where an interface's address came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// A lease taken at `since` (ns) for `lease_s` seconds.
    Dhcp {
        since: u64,
        lease_s: u32,
    },
    Static,
    /// The written fallback, after DHCP went unanswered.
    Fallback,
}

/// An address and what goes with it, as applied to an interface.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Applied {
    pub addr: Ipv4,
    pub prefix: u8,
    pub gateway: Option<Ipv4>,
    pub dns: Vec<Ipv4>,
    pub source: Source,
}

impl Applied {
    fn of(s: &Static, source: Source) -> Applied {
        Applied {
            addr: s.addr,
            prefix: s.prefix,
            gateway: s.gateway,
            dns: s.dns.clone(),
            source,
        }
    }

    /// `A.B.C.D/N [gateway G] [dns D …]`.
    fn text(&self) -> String {
        let mut t = format!("{}/{}", dotted(self.addr), self.prefix);
        if let Some(g) = self.gateway {
            t += &format!(" gateway {}", dotted(g));
        }
        if !self.dns.is_empty() {
            t += " dns";
            for d in &self.dns {
                t += &format!(" {}", dotted(*d));
            }
        }
        t
    }
}

/// How one interface gets its address over time (module docs, "Addresses"): no smoltcp here,
/// so the host tests drive it with a hand-set clock.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Addressing {
    conf: IfaceConf,
    applied: Option<Applied>,
    /// When the fallback is applied if no lease came by then.
    fallback_at: Option<u64>,
}

impl Addressing {
    /// Starts at `now`: a static address is applied at once; DHCP waits for a lease, and its
    /// fallback (if written) for [`FALLBACK_AFTER_NS`].
    pub fn new(conf: IfaceConf, now: u64) -> Addressing {
        let mut a = Addressing {
            conf,
            applied: None,
            fallback_at: None,
        };
        match &a.conf {
            IfaceConf::Static(s) => a.applied = Some(Applied::of(s, Source::Static)),
            IfaceConf::Dhcp { .. } => a.wait_for_fallback(now),
        }
        a
    }

    fn wait_for_fallback(&mut self, now: u64) {
        if let IfaceConf::Dhcp {
            fallback: Some(_), ..
        } = self.conf
        {
            self.fallback_at = Some(now.saturating_add(FALLBACK_AFTER_NS));
        }
    }

    pub fn applied(&self) -> Option<&Applied> {
        self.applied.as_ref()
    }

    /// Whether the interface runs a DHCP client.
    pub fn dhcp(&self) -> bool {
        matches!(self.conf, IfaceConf::Dhcp { .. })
    }

    /// When [`Addressing::tick`] has something to do.
    pub fn deadline(&self) -> Option<u64> {
        self.fallback_at
    }

    /// Applies the fallback if its wait is over: whether the address changed.
    pub fn tick(&mut self, now: u64) -> bool {
        if !self.fallback_at.is_some_and(|at| at <= now) {
            return false;
        }
        self.fallback_at = None;
        match &self.conf {
            IfaceConf::Dhcp {
                fallback: Some(s), ..
            } if self.applied.is_none() => {
                self.applied = Some(Applied::of(s, Source::Fallback));
                true
            }
            _ => false,
        }
    }

    /// The DNS servers in use: what is applied (a static address's, the fallback's, or a
    /// lease's, the line's standing in for the lease's), else, on DHCP before a lease, the
    /// line's (`dhcp dns D …`; none for plain `dhcp`).
    pub fn dns(&self) -> &[Ipv4] {
        match (&self.applied, &self.conf) {
            (Some(a), _) => &a.dns,
            (None, IfaceConf::Dhcp { dns, .. }) => dns,
            (None, IfaceConf::Static(_)) => &[],
        }
    }

    /// A lease, already checked ([`check_lease`]), replaces whatever is applied; the line's
    /// DNS servers, if it names any, replace the lease's.
    pub fn lease(&mut self, lease: Lease, now: u64) {
        self.fallback_at = None;
        let dns = match &self.conf {
            IfaceConf::Dhcp { dns, .. } if !dns.is_empty() => dns.clone(),
            _ => lease.dns,
        };
        self.applied = Some(Applied {
            addr: lease.addr,
            prefix: lease.prefix,
            gateway: lease.gateway,
            dns,
            source: Source::Dhcp {
                since: now,
                lease_s: lease.lease_s,
            },
        });
    }

    /// The lease is lost: its address goes, and the fallback's wait starts again. Whether
    /// anything changed.
    pub fn lost(&mut self, now: u64) -> bool {
        if !matches!(
            self.applied,
            Some(Applied {
                source: Source::Dhcp { .. },
                ..
            })
        ) {
            return false;
        }
        self.applied = None;
        self.wait_for_fallback(now);
        true
    }
}

/// Puts `applied`'s address and default route on `iface` (or takes them off).
fn apply(iface: &mut Interface, applied: Option<&Applied>) {
    iface.update_ip_addrs(|addrs| {
        addrs.clear();
        if let Some(a) = applied {
            let [b0, b1, b2, b3] = a.addr;
            let cidr = Ipv4Cidr::new(Ipv4Address::new(b0, b1, b2, b3), a.prefix);
            // One address in an empty list: always fits.
            let _ = addrs.push(IpCidr::Ipv4(cidr));
        }
    });
    let routes = iface.routes_mut();
    routes.remove_default_ipv4_route();
    if let Some(g) = applied.and_then(|a| a.gateway) {
        // The default route replaces the one just removed: always fits.
        let _ = routes.add_default_ipv4_route(Ipv4Address::from(g));
    }
}

/// One of the interfaces, naming its socket set.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Which {
    Lo,
    Net0,
}

impl Which {
    /// The interfaces in order.
    pub const ALL: [Which; 2] = [Which::Lo, Which::Net0];
}

/// `lo`'s device: what it sends is queued and received at the next poll, in order (as
/// smoltcp's `Loopback`, but with the queue in sight; module docs, "Loopback").
#[derive(Debug, Default)]
pub struct LoopDev {
    queue: VecDeque<Vec<u8>>,
    /// Whether a ping is answered ([`drops_echo_request`]); set by [`Stack`] from the
    /// settings. `Default` is `false` here, `Stack::new` sets it from the file.
    answer_ping: bool,
}

/// `lo`'s broadcast addresses: the limited broadcast and 127/8's.
const LO_BROADCASTS: [Ipv4; 2] = [[255, 255, 255, 255], [127, 255, 255, 255]];

/// Whether `frame` is an IPv4 ICMP echo request ([`drops_echo_request`] drops it): `netd`
/// answers pings only through smoltcp's `auto-icmp-echo-reply`, a compile-time feature with
/// no runtime switch (R3, invariant NET8), so the frames it must not answer are dropped
/// before smoltcp sees them, on `net0`'s receive path and on `lo`'s queue.
///
/// True for an echo request (IPv4, ICMP type 8) when `answer` is false, and, whatever
/// `answer` says, when its destination is one of `broadcasts` (255.255.255.255 and the
/// interface's subnet broadcast): as Linux does by default (`icmp_echo_ignore_broadcasts`),
/// since smoltcp would otherwise answer a broadcast request. Anything else, a reply, another
/// ICMP type or protocol, another EtherType, or a frame too short to tell, is not dropped.
pub fn drops_echo_request(frame: &[u8], answer: bool, broadcasts: &[Ipv4]) -> bool {
    const ETHERTYPE_IPV4: [u8; 2] = [0x08, 0x00];
    const ICMP: u8 = 1;
    const ECHO_REQUEST: u8 = 8;
    const IP: usize = 14;
    if frame.len() < IP + 20 || frame[12..14] != ETHERTYPE_IPV4 || frame[IP] >> 4 != 4 {
        return false;
    }
    let header = usize::from(frame[IP] & 0x0f) * 4;
    if header < 20 || frame.len() <= IP + header || frame[IP + 9] != ICMP {
        return false;
    }
    if frame[IP + header] != ECHO_REQUEST {
        return false;
    }
    let dst: Ipv4 = [
        frame[IP + 16],
        frame[IP + 17],
        frame[IP + 18],
        frame[IP + 19],
    ];
    !answer || broadcasts.contains(&dst)
}

impl LoopDev {
    /// Whether frames wait to be received.
    pub fn busy(&self) -> bool {
        !self.queue.is_empty()
    }
}

/// A frame `lo` received.
pub struct LoRx(Vec<u8>);

impl phy::RxToken for LoRx {
    fn consume<R, F>(self, f: F) -> R
    where
        F: FnOnce(&[u8]) -> R,
    {
        f(&self.0)
    }
}

/// A frame `lo` sends: queued for the next receive.
pub struct LoTx<'a>(&'a mut VecDeque<Vec<u8>>);

impl phy::TxToken for LoTx<'_> {
    fn consume<R, F>(self, len: usize, f: F) -> R
    where
        F: FnOnce(&mut [u8]) -> R,
    {
        let mut buf = vec![0u8; len];
        let r = f(&mut buf);
        self.0.push_back(buf);
        r
    }
}

impl phy::Device for LoopDev {
    type RxToken<'a> = LoRx;
    type TxToken<'a> = LoTx<'a>;

    fn receive(&mut self, _: Instant) -> Option<(LoRx, LoTx<'_>)> {
        while let Some(frame) = self.queue.pop_front() {
            if drops_echo_request(&frame, self.answer_ping, &LO_BROADCASTS) {
                continue;
            }
            return Some((LoRx(frame), LoTx(&mut self.queue)));
        }
        None
    }

    fn transmit(&mut self, _: Instant) -> Option<LoTx<'_>> {
        Some(LoTx(&mut self.queue))
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut caps = DeviceCapabilities::default();
        caps.medium = Medium::Ethernet;
        caps.max_transmission_unit = 65535;
        caps.checksum = ChecksumCapabilities::ignored();
        caps
    }
}

struct Lo {
    iface: Interface,
    dev: LoopDev,
    sockets: SocketSet<'static>,
}

struct Net0 {
    iface: Interface,
    sockets: SocketSet<'static>,
    /// The DHCP client, in the socket set while `net0` uses DHCP and is up.
    dhcp: Option<SocketHandle>,
    /// The DHCP client otherwise (module docs, "Changes"): kept with its packet buffer.
    parked: Option<dhcpv4::Socket<'static>>,
    addressing: Addressing,
    mac: [u8; 6],
}

/// `lo`, `net0` and the frame device (see the module docs).
pub struct Stack {
    lo: Lo,
    net0: Option<Net0>,
    dev: NetDevice,
    conf: IfaceConf,
    /// `net0` taken down (`Configure`'s `Down`) until it is brought up again.
    down: bool,
    seed: u64,
    log: Vec<String>,
    /// The driver's trouble logged in this window: when it started, the lines logged, and
    /// those left out ([`TROUBLE_LOG_MAX`]).
    trouble: (u64, u32, u32),
    /// Refusals in a row since a driver last brought `net0` up ([`Stack::take_refused`]).
    refusals: u32,
    /// How many times a driver brought `net0` up again after the first
    /// ([`Iface::driver_restarts`]).
    driver_restarts: u32,
}

impl Stack {
    /// `lo` alone (`net0` comes with its device), with `conf`'s settings for `net0` (down if
    /// its line is marked so) and smoltcp's random seed.
    pub fn new(conf: &NetConf, seed: u64, now: u64) -> Stack {
        let mut dev = LoopDev {
            answer_ping: conf.answer_ping(),
            ..LoopDev::default()
        };
        let mut config = Config::new(HardwareAddress::Ethernet(EthernetAddress(LO_MAC)));
        config.random_seed = seed;
        let mut iface = Interface::new(config, &mut dev, instant(now));
        iface.update_ip_addrs(|addrs| {
            let _ = addrs.push(IpCidr::Ipv4(Ipv4Cidr::new(Ipv4Address::LOCALHOST, 8)));
        });
        Stack {
            lo: Lo {
                iface,
                dev,
                sockets: SocketSet::new(Vec::new()),
            },
            net0: None,
            dev: NetDevice::new().with_answer_ping(conf.answer_ping()),
            conf: conf.get(NET0).cloned().unwrap_or(IfaceConf::Dhcp {
                dns: Vec::new(),
                fallback: None,
            }),
            down: conf.is_down(NET0),
            seed,
            log: Vec::new(),
            trouble: (now, 0, 0),
            refusals: 0,
            driver_restarts: 0,
        }
    }

    /// `net0`'s setting now.
    pub fn net0_conf(&self) -> &IfaceConf {
        &self.conf
    }

    /// Whether `net0` was taken down ([`Stack::set_down`]).
    pub fn is_down(&self) -> bool {
        self.down
    }

    /// `net0` gets its address by `conf` from `now` (module docs, "Changes"): what was
    /// applied goes, and the new setting starts as at a start (a static address at once, DHCP
    /// asked again). Kept for `net0` if its device has not answered yet.
    pub fn reconfigure(&mut self, conf: IfaceConf, now: u64) {
        self.conf = conf;
        self.renew(now);
        self.log.push(format!("netd: {NET0} reconfigured"));
    }

    /// Takes `net0` down (`true`: no address, no route, no DHCP; its sockets stay) or brings it
    /// up again (its setting starts over). Nothing if it is so already.
    pub fn set_down(&mut self, down: bool, now: u64) {
        if self.down == down {
            return;
        }
        self.down = down;
        self.renew(now);
        let word = if down { "down" } else { "up" };
        self.log.push(format!("netd: {NET0} taken {word}"));
    }

    /// `Renew` (ruling R5, [`crate::configure::renew`], which checks that `net0` is up and on
    /// DHCP): the DHCP client starts over at `now`, the lease held going, and asks for a
    /// lease at once. The setting is unchanged. Kept for `net0` if its device has not
    /// answered yet (it asks anyway once it does).
    pub fn renew_lease(&mut self, now: u64) {
        self.renew(now);
        self.log
            .push(format!("netd: {NET0} renewing its DHCP lease"));
    }

    /// Starts `net0`'s addressing over from its setting and whether it is down.
    fn renew(&mut self, now: u64) {
        let down = self.down;
        let Some(n) = &mut self.net0 else {
            return;
        };
        if let Some(h) = n.dhcp.take()
            && let smoltcp::socket::Socket::Dhcpv4(socket) = n.sockets.remove(h)
        {
            n.parked = Some(socket);
        }
        n.addressing = Addressing::new(self.conf.clone(), now);
        if n.addressing.dhcp()
            && !down
            && let Some(mut socket) = n.parked.take()
        {
            socket.reset();
            n.dhcp = Some(n.sockets.add(socket));
        }
        apply(
            &mut n.iface,
            if down { None } else { n.addressing.applied() },
        );
        self.sync_lo_addrs();
    }

    /// Gives `lo` `net0`'s addresses now as `/32`s beside 127.0.0.1/8 (R7, module docs
    /// "Own addresses"), dropping any `net0` no longer holds. The one place `lo`'s addresses
    /// follow `net0`'s: called wherever `net0`'s are applied ([`apply`]). smoltcp's default
    /// of two addresses per interface fits 127.0.0.1/8 and `net0`'s one address.
    fn sync_lo_addrs(&mut self) {
        let own = self.frame_addrs();
        self.lo.iface.update_ip_addrs(|addrs| {
            addrs.clear();
            let _ = addrs.push(IpCidr::Ipv4(Ipv4Cidr::new(Ipv4Address::LOCALHOST, 8)));
            for [b0, b1, b2, b3] in own {
                let cidr = Ipv4Cidr::new(Ipv4Address::new(b0, b1, b2, b3), 32);
                // `net0` holds one address: it fits beside 127.0.0.1/8.
                let _ = addrs.push(IpCidr::Ipv4(cidr));
            }
        });
    }

    /// The log lines since the last call.
    pub fn take_log(&mut self) -> Vec<String> {
        std::mem::take(&mut self.log)
    }

    /// The frame device's connection, while there is one.
    pub fn driver(&self) -> Option<Handle> {
        self.dev.conn()
    }

    /// Starts on the new connection `conn` to `/dev/net0`: the first, or the next driver's
    /// (with a fresh pool, [`NetDevice::open`]).
    pub fn attach(&mut self, sys: &mut impl Sys, conn: Handle) -> Result<(), Error> {
        self.dev.open(sys, conn)
    }

    /// The driver's connection closed: the device lets go of it and of its pool at once;
    /// `net0` and its sockets stay (NET7).
    pub fn driver_gone(&mut self, sys: &mut impl Sys) {
        self.dev.gone(sys);
        self.log
            .push("netd: driver gone; reopening /dev/net0".to_string());
    }

    /// One message from the driver.
    pub fn driver_message(&mut self, sys: &mut impl Sys, msg: &[u8], now: u64) {
        for note in self.dev.message(msg, now) {
            match note {
                Note::Ready { mac, .. } => self.net0_ready(sys, mac, now),
                Note::Link(up) => self.log.push(format!(
                    "netd: net0 link {}",
                    if up { "up" } else { "down" }
                )),
                Note::Trouble(why) => self.trouble(why, now),
            }
        }
    }

    /// Logs the driver's trouble `why`, at most [`TROUBLE_LOG_MAX`] lines per
    /// [`TROUBLE_WINDOW_NS`].
    fn trouble(&mut self, why: String, now: u64) {
        let (since, logged, left_out) = &mut self.trouble;
        if now.saturating_sub(*since) >= TROUBLE_WINDOW_NS {
            if *left_out > 0 {
                self.log.push(format!(
                    "netd: net0: {left_out} more driver troubles not logged"
                ));
            }
            (*since, *logged, *left_out) = (now, 0, 0);
        }
        if *logged < TROUBLE_LOG_MAX {
            *logged += 1;
            self.log.push(format!("netd: net0: {why}"));
        } else {
            *left_out += 1;
        }
    }

    /// Whether the device is stuck on a refusal ([`crate::device::Phase::Refused`]): if so its
    /// connection and pool are let go at once, as when the driver is gone, and the pause
    /// before the caller opens `/dev/net0` again is returned: [`REFUSED_REOPEN_NS`], doubled
    /// for each refusal in a row, at most [`REFUSED_REOPEN_MAX_NS`]; a driver that brings
    /// `net0` up starts the count again. The line it logs counts as the driver's trouble
    /// (at most [`TROUBLE_LOG_MAX`] lines per window). `net0` and its sockets stay (NET7).
    pub fn take_refused(&mut self, sys: &mut impl Sys, now: u64) -> Option<u64> {
        if self.dev.phase() != crate::device::Phase::Refused {
            return None;
        }
        self.dev.gone(sys);
        self.trouble("the driver refused; reopening /dev/net0".to_string(), now);
        let wait = REFUSED_REOPEN_NS << self.refusals.min(5);
        self.refusals = self.refusals.saturating_add(1);
        Some(wait.min(REFUSED_REOPEN_MAX_NS))
    }

    /// The device moves frames: `net0` is made the first time, and keeps everything after.
    fn net0_ready(&mut self, sys: &mut impl Sys, mac: [u8; 6], now: u64) {
        self.refusals = 0;
        self.log
            .push(format!("netd: {NET0} up, mac {}", mac_text(mac)));
        if let Some(n) = &mut self.net0 {
            // A driver came back (NET7): `net0` was made by an earlier one.
            self.driver_restarts = self.driver_restarts.saturating_add(1);
            if n.mac != mac {
                n.mac = mac;
                n.iface
                    .set_hardware_addr(HardwareAddress::Ethernet(EthernetAddress(mac)));
            }
            return;
        }
        let mut config = Config::new(HardwareAddress::Ethernet(EthernetAddress(mac)));
        config.random_seed = self.seed ^ 0x6e65_7430;
        let mut iface = Interface::new(config, &mut self.dev.phy(sys), instant(now));
        let mut sockets = SocketSet::new(Vec::new());
        let addressing = Addressing::new(self.conf.clone(), now);
        let mut socket = dhcpv4::Socket::new();
        // The packet is kept to read the lease time; one buffer for `netd`'s life.
        let buf: &'static mut [u8] = Box::leak(vec![0u8; DHCP_PACKET_MAX].into_boxed_slice());
        socket.set_receive_packet_buffer(buf);
        let (dhcp, parked) = if addressing.dhcp() && !self.down {
            (Some(sockets.add(socket)), None)
        } else {
            (None, Some(socket))
        };
        let applied = if self.down {
            None
        } else {
            addressing.applied()
        };
        apply(&mut iface, applied);
        if let Some(a) = applied {
            self.log.push(format!("netd: {NET0} static {}", a.text()));
        }
        self.net0 = Some(Net0 {
            iface,
            sockets,
            dhcp,
            parked,
            addressing,
            mac,
        });
        self.sync_lo_addrs();
    }

    /// A lease from the DHCP client: checked, then applied or ignored (module docs).
    pub(crate) fn take_lease(&mut self, mut lease: Lease, now: u64) {
        let Some(n) = &mut self.net0 else {
            return;
        };
        let offered = format!("{}/{}", dotted(lease.addr), lease.prefix);
        match check_lease(&mut lease) {
            Err(why) => {
                self.log
                    .push(format!("netd: {NET0} lease {offered} ignored: {why}"));
            }
            Ok(dropped) => {
                for d in dropped {
                    self.log.push(format!(
                        "netd: {NET0} lease: DNS server {} ignored",
                        dotted(d)
                    ));
                }
                let lease_s = lease.lease_s;
                n.addressing.lease(lease, now);
                apply(&mut n.iface, n.addressing.applied());
                if let Some(a) = n.addressing.applied() {
                    self.log
                        .push(format!("netd: {NET0} lease {} ({lease_s} s)", a.text()));
                }
            }
        }
        self.sync_lo_addrs();
    }

    /// The DHCP client lost its lease.
    pub(crate) fn lease_lost(&mut self, now: u64) {
        if let Some(n) = &mut self.net0
            && n.addressing.lost(now)
        {
            apply(&mut n.iface, None);
            self.log.push(format!("netd: {NET0} lease lost"));
            self.sync_lo_addrs();
        }
    }

    /// One turn: the loopback (until its queue is empty, at most [`LO_ROUNDS`] times), the
    /// device's wait, `net0` and its DHCP client, the fallback's wait, then what the device
    /// has to send.
    pub fn poll(&mut self, sys: &mut impl Sys, now: u64) {
        let t = instant(now);
        let lo = &mut self.lo;
        for _ in 0..LO_ROUNDS {
            lo.iface.poll(t, &mut lo.dev, &mut lo.sockets);
            if !lo.dev.busy() {
                break;
            }
        }
        self.dev.tick(sys, now);
        let mut event = None;
        if let Some(n) = &mut self.net0 {
            self.dev.set_applied(n.addressing.applied());
            n.iface.poll(t, &mut self.dev.phy(sys), &mut n.sockets);
            if let Some(h) = n.dhcp {
                event = match n.sockets.get_mut::<dhcpv4::Socket>(h).poll() {
                    None => None,
                    Some(dhcpv4::Event::Deconfigured) => Some(None),
                    Some(dhcpv4::Event::Configured(c)) => {
                        let lease_s = c
                            .packet
                            .and_then(|p| DhcpRepr::parse(&p).ok().and_then(|r| r.lease_duration))
                            .unwrap_or(0);
                        Some(Some(Lease {
                            addr: c.address.address().octets(),
                            prefix: c.address.prefix_len(),
                            gateway: c.router.map(|r| r.octets()),
                            dns: c.dns_servers.iter().map(|d| d.octets()).collect(),
                            lease_s,
                        }))
                    }
                };
            }
        }
        match event {
            Some(Some(lease)) => self.take_lease(lease, now),
            Some(None) => self.lease_lost(now),
            None => {}
        }
        if let Some(n) = &mut self.net0
            && !self.down
            && n.addressing.tick(now)
        {
            apply(&mut n.iface, n.addressing.applied());
            if let Some(a) = n.addressing.applied() {
                self.log.push(format!(
                    "netd: {NET0} fallback {} (no DHCP answer in {} s)",
                    a.text(),
                    FALLBACK_AFTER_NS / NS_PER_S
                ));
            }
            self.sync_lo_addrs();
        }
        // What this turn queued on `net0` goes out now.
        if let Some(n) = &mut self.net0 {
            self.dev.set_applied(n.addressing.applied());
            n.iface.poll(t, &mut self.dev.phy(sys), &mut n.sockets);
        }
        self.dev.flush(sys);
    }

    /// When [`Stack::poll`] must run next (absolute ns), if nothing comes before.
    pub fn poll_at(&mut self, now: u64) -> Option<u64> {
        let t = instant(now);
        let lo = &mut self.lo;
        // Frames still queued on `lo` (more than one turn's rounds): the next turn at once.
        let mut at = if lo.dev.busy() {
            Some(now)
        } else {
            lo.iface.poll_at(t, &lo.sockets).map(ns)
        };
        let mut earliest = |x: Option<u64>| {
            if let Some(x) = x {
                at = Some(at.map_or(x, |a| a.min(x)));
            }
        };
        earliest(self.dev.poll_at());
        if let Some(n) = &mut self.net0 {
            // smoltcp asks for a poll at once while it has frames to send; with no transmit
            // slot free (or no driver) that would spin: the driver's `Sent` (or the reopen)
            // brings the next turn instead.
            let net0 = n.iface.poll_at(t, &n.sockets).map(ns);
            earliest(net0.filter(|&a| a > now || self.dev.can_transmit()));
            if !self.down {
                earliest(n.addressing.deadline());
            }
        }
        at.map(|a| a.max(now))
    }

    /// The frame devices' interfaces' addresses (`net0`'s), never `lo`'s: what
    /// [`crate::access::may_bind`] takes as `iface_addrs`.
    pub fn frame_addrs(&self) -> Vec<Ipv4> {
        self.net0
            .iter()
            .flat_map(|n| n.iface.ip_addrs())
            .map(|c| match c.address() {
                smoltcp::wire::IpAddress::Ipv4(a) => a.octets(),
            })
            .collect()
    }

    /// Whether `which` exists now (`lo` always; `net0` once its device first answered).
    pub fn has(&self, which: Which) -> bool {
        match which {
            Which::Lo => true,
            Which::Net0 => self.net0.is_some(),
        }
    }

    /// The interface and the socket set of `which`, if it exists.
    pub fn parts(&mut self, which: Which) -> Option<(&mut Interface, &mut SocketSet<'static>)> {
        match which {
            Which::Lo => Some((&mut self.lo.iface, &mut self.lo.sockets)),
            Which::Net0 => self.net0.as_mut().map(|n| (&mut n.iface, &mut n.sockets)),
        }
    }

    /// The socket set of `which`, if it exists.
    pub fn sockets(&mut self, which: Which) -> Option<&mut SocketSet<'static>> {
        self.parts(which).map(|(_, s)| s)
    }

    /// The interface a packet to `dst` leaves by: `lo` for 127.0.0.0/8 and for `net0`'s own
    /// addresses (R7, module docs "Own addresses"); `net0` for anything else while it has an
    /// address; `None` (no route) otherwise.
    pub fn route(&self, dst: Ipv4) -> Option<Which> {
        let own = self.frame_addrs();
        if dst[0] == 127 || own.contains(&dst) {
            Some(Which::Lo)
        } else if !own.is_empty() {
            Some(Which::Net0)
        } else {
            None
        }
    }

    /// Every interface, for a `Status` request (`crate::serve::get_status` adds how the
    /// running settings stand against `/etc/net.conf`).
    pub fn interfaces(&self, now: u64) -> Vec<Iface> {
        let mut interfaces = vec![Iface {
            name: LO.to_string(),
            mac: LO_MAC,
            up: true,
            addr: Some(([127, 0, 0, 1], 8)),
            gateway: None,
            dns: Vec::new(),
            dhcp: false,
            lease_s: 0,
            rx_frames: 0,
            tx_frames: 0,
            rx_dropped: 0,
            driver_restarts: 0,
        }];
        if let Some(n) = &self.net0 {
            let applied = if self.down {
                None
            } else {
                n.addressing.applied()
            };
            let c = self.dev.counters();
            let (dhcp, lease_s) = match applied.map(|a| a.source) {
                Some(Source::Dhcp { since, lease_s }) => {
                    let held = now.saturating_sub(since) / NS_PER_S;
                    (
                        true,
                        lease_s.saturating_sub(u32::try_from(held).unwrap_or(u32::MAX)),
                    )
                }
                _ => (false, 0),
            };
            interfaces.push(Iface {
                name: NET0.to_string(),
                mac: n.mac,
                up: self.dev.up() && !self.down,
                addr: applied.map(|a| (a.addr, a.prefix)),
                gateway: applied.and_then(|a| a.gateway),
                dns: if self.down {
                    Vec::new()
                } else {
                    n.addressing.dns().to_vec()
                },
                dhcp,
                lease_s,
                rx_frames: c.rx_frames,
                tx_frames: c.tx_frames,
                rx_dropped: c.rx_dropped,
                driver_restarts: self.driver_restarts,
            });
        }
        interfaces
    }
}

#[cfg(test)]
mod tests {
    use sumi_abi::Handle;
    use sumi_proto::OK;
    use sumi_proto::netdev;

    use super::*;
    use crate::conf::parse;
    use crate::device::testing::{MAC, info_reply, last, status_reply};
    use crate::sys::Fake;

    const CONN: u64 = 7;
    const S: u64 = NS_PER_S;

    /// A stack whose `net0` came up at `now` over a fake driver.
    fn up(conf: &str, now: u64) -> (Stack, Fake) {
        let mut fake = Fake::default();
        let mut stack = Stack::new(&parse(conf).unwrap(), 1, now);
        stack.attach(&mut fake, Handle(CONN)).unwrap();
        let (info, _, _) = last(&fake, CONN, netdev::GET_INFO);
        let (attach, _, _) = last(&fake, CONN, netdev::ATTACH_POOL);
        stack.driver_message(&mut fake, &info_reply(&info, true), now);
        stack.driver_message(&mut fake, &status_reply(&attach, OK), now);
        (stack, fake)
    }

    fn net0(stack: &Stack, now: u64) -> Iface {
        stack.interfaces(now)[1].clone()
    }

    /// With `dhcp fallback static`, nothing answering DHCP for 10 s applies the fallback (and
    /// not a moment before); a lease then replaces it, and losing the lease starts the wait
    /// again.
    #[test]
    fn static_fallback_after_10s() {
        let t0 = 5 * S;
        let (mut stack, mut fake) = up(
            "net0 = dhcp fallback static 192.168.1.9/16 gateway 192.168.1.1 dns 192.168.1.1\n",
            t0,
        );
        assert!(
            stack
                .take_log()
                .contains(&"netd: net0 up, mac 52:54:00:12:34:56".to_string())
        );
        stack.poll(&mut fake, t0);
        // DHCP asked (a discover went out); no address yet.
        assert!(fake.sent.iter().any(|(c, b, _)| *c == CONN
            && sumi_proto::header::Header::decode(b).unwrap().ordinal == netdev::TRANSMIT));
        stack.poll(&mut fake, t0 + FALLBACK_AFTER_NS - 1);
        assert!(stack.frame_addrs().is_empty());
        assert_eq!(net0(&stack, t0).addr, None);
        assert!(stack.poll_at(t0 + 1).unwrap() <= t0 + FALLBACK_AFTER_NS);
        stack.poll(&mut fake, t0 + FALLBACK_AFTER_NS);
        assert_eq!(stack.frame_addrs(), [[192, 168, 1, 9]]);
        let s = net0(&stack, t0 + FALLBACK_AFTER_NS);
        assert_eq!(s.addr, Some(([192, 168, 1, 9], 16)));
        assert_eq!(s.gateway, Some([192, 168, 1, 1]));
        assert_eq!(s.dns, [[192, 168, 1, 1]]);
        assert!(!s.dhcp);
        assert!(
            stack.take_log().contains(
                &"netd: net0 fallback 192.168.1.9/16 gateway 192.168.1.1 dns 192.168.1.1 \
              (no DHCP answer in 10 s)"
                    .to_string()
            )
        );
        // DHCP answers at last: the lease replaces the fallback.
        let t1 = t0 + 20 * S;
        stack.take_lease(
            Lease {
                addr: [10, 0, 2, 15],
                prefix: 24,
                gateway: Some([10, 0, 2, 2]),
                dns: vec![[10, 0, 2, 3]],
                lease_s: 86400,
            },
            t1,
        );
        assert_eq!(stack.frame_addrs(), [[10, 0, 2, 15]]);
        assert_eq!(
            stack.take_log(),
            ["netd: net0 lease 10.0.2.15/24 gateway 10.0.2.2 dns 10.0.2.3 (86400 s)"]
        );
        let s = net0(&stack, t1 + 100 * S);
        assert!(s.dhcp);
        assert_eq!(s.lease_s, 86300);
        // Lost: no address, and the fallback again 10 s later.
        stack.lease_lost(t1 + S);
        assert!(stack.frame_addrs().is_empty());
        assert_eq!(stack.take_log(), ["netd: net0 lease lost"]);
        stack.poll(&mut fake, t1 + S + FALLBACK_AFTER_NS - 1);
        assert!(stack.frame_addrs().is_empty());
        stack.poll(&mut fake, t1 + S + FALLBACK_AFTER_NS);
        assert_eq!(stack.frame_addrs(), [[192, 168, 1, 9]]);
    }

    /// `dhcp dns D …` (milestone 3 Task 5): the line's DNS servers are shown from the moment
    /// the setting applies, before any lease; a lease's address and gateway are taken but its
    /// servers are replaced by the line's; losing the lease keeps the line's; and once the
    /// fallback applies, the fallback's servers are used.
    #[test]
    fn lease_dns_is_replaced_by_the_lines() {
        let t0 = 5 * S;
        let (mut stack, mut fake) = up(
            "net0 = dhcp dns 127.0.0.1 fallback static 192.168.1.9/16 dns 192.168.1.1\n",
            t0,
        );
        stack.take_log();
        stack.poll(&mut fake, t0);
        let s = net0(&stack, t0);
        assert_eq!(s.addr, None);
        assert_eq!(s.dns, [[127, 0, 0, 1]]);
        stack.take_lease(
            Lease {
                addr: [10, 0, 2, 15],
                prefix: 24,
                gateway: Some([10, 0, 2, 2]),
                dns: vec![[10, 0, 2, 3]],
                lease_s: 86400,
            },
            t0 + S,
        );
        let s = net0(&stack, t0 + S);
        assert_eq!(s.addr, Some(([10, 0, 2, 15], 24)));
        assert_eq!(s.gateway, Some([10, 0, 2, 2]));
        assert!(s.dhcp);
        assert_eq!(s.dns, [[127, 0, 0, 1]]);
        assert_eq!(
            stack.take_log(),
            ["netd: net0 lease 10.0.2.15/24 gateway 10.0.2.2 dns 127.0.0.1 (86400 s)"]
        );
        // Lost: no address, the line's servers still.
        let t1 = t0 + 2 * S;
        stack.lease_lost(t1);
        let s = net0(&stack, t1);
        assert_eq!(s.addr, None);
        assert_eq!(s.dns, [[127, 0, 0, 1]]);
        // The fallback applies: its servers.
        stack.poll(&mut fake, t1 + FALLBACK_AFTER_NS);
        let s = net0(&stack, t1 + FALLBACK_AFTER_NS);
        assert_eq!(s.addr, Some(([192, 168, 1, 9], 16)));
        assert_eq!(s.dns, [[192, 168, 1, 1]]);
        // Taken down: nothing applies, so no servers either.
        stack.set_down(true, t1 + FALLBACK_AFTER_NS);
        assert!(net0(&stack, t1 + FALLBACK_AFTER_NS).dns.is_empty());

        // Without a line's servers a lease's own are used, as before.
        let (mut plain, _fake) = up("net0 = dhcp\n", t0);
        assert!(net0(&plain, t0).dns.is_empty());
        plain.take_lease(
            Lease {
                addr: [10, 0, 2, 15],
                prefix: 24,
                gateway: None,
                dns: vec![[10, 0, 2, 3]],
                lease_s: 60,
            },
            t0,
        );
        assert_eq!(net0(&plain, t0).dns, [[10, 0, 2, 3]]);
    }

    /// Plain `dhcp` has no fallback: no address however long DHCP is silent.
    #[test]
    fn dhcp_without_fallback_waits() {
        let (mut stack, mut fake) = up("", 0);
        stack.poll(&mut fake, 0);
        stack.poll(&mut fake, 60 * S);
        assert!(stack.frame_addrs().is_empty());
        assert!(net0(&stack, 60 * S).addr.is_none());
    }

    /// A lease whose address or gateway is no host's (0/8, 127/8, 224/3) is ignored, the
    /// address before it kept; a DNS server outside the DNS rule is left out, the rest kept.
    #[test]
    fn leases_outside_the_host_rule_are_ignored() {
        let (mut stack, _fake) = up("net0 = static 10.0.2.15/24\n", 0);
        stack.take_log();
        let lease = |addr, gateway, dns: Vec<Ipv4>| Lease {
            addr,
            prefix: 8,
            gateway,
            dns,
            lease_s: 60,
        };
        for (bad, why) in [
            (lease([127, 0, 0, 5], None, vec![]), "not a host's address"),
            (lease([0, 1, 2, 3], None, vec![]), "not a host's address"),
            (lease([224, 0, 0, 1], None, vec![]), "not a host's address"),
            (
                lease([255, 255, 255, 255], None, vec![]),
                "not a host's address",
            ),
            (
                lease([10, 0, 0, 9], Some([127, 0, 0, 1]), vec![]),
                "the gateway is not a host's address",
            ),
            (
                lease([10, 0, 0, 9], Some([0, 0, 0, 0]), vec![]),
                "the gateway is not a host's address",
            ),
            (
                lease([10, 0, 0, 9], Some([239, 1, 1, 1]), vec![]),
                "the gateway is not a host's address",
            ),
        ] {
            let offered = format!("{}/8", dotted(bad.addr));
            stack.take_lease(bad, 0);
            assert_eq!(stack.frame_addrs(), [[10, 0, 2, 15]]);
            assert_eq!(
                stack.take_log(),
                [format!("netd: net0 lease {offered} ignored: {why}")]
            );
        }
        stack.take_lease(
            lease(
                [10, 0, 0, 9],
                Some([10, 0, 0, 1]),
                vec![
                    [0, 0, 0, 1],
                    [10, 0, 0, 1],
                    [224, 0, 0, 251],
                    [127, 0, 0, 53],
                ],
            ),
            0,
        );
        assert_eq!(stack.frame_addrs(), [[10, 0, 0, 9]]);
        assert_eq!(net0(&stack, 0).dns, [[10, 0, 0, 1], [127, 0, 0, 53]]);
        assert_eq!(
            stack.take_log(),
            [
                "netd: net0 lease: DNS server 0.0.0.1 ignored",
                "netd: net0 lease: DNS server 224.0.0.251 ignored",
                "netd: net0 lease 10.0.0.9/8 gateway 10.0.0.1 dns 10.0.0.1 127.0.0.53 (60 s)",
            ]
        );
    }

    /// `frame_addrs` is the frame devices' addresses: never `lo`'s 127.0.0.1, which `status`
    /// still shows; nothing without a device.
    #[test]
    fn frame_addrs_leave_out_lo() {
        let stack = Stack::new(&parse("").unwrap(), 1, 0);
        assert!(stack.frame_addrs().is_empty());
        let s = stack.interfaces(0);
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].name, "lo");
        assert_eq!(s[0].addr, Some(([127, 0, 0, 1], 8)));
        let (stack, _fake) = up("net0 = static 10.0.2.15/24 gateway 10.0.2.2\n", 0);
        assert_eq!(stack.frame_addrs(), [[10, 0, 2, 15]]);
        let s = net0(&stack, 0);
        assert_eq!(s.name, "net0");
        assert_eq!(s.mac, MAC);
        assert!(s.up);
        assert_eq!(s.addr, Some(([10, 0, 2, 15], 24)));
        assert!(!s.dhcp);
    }

    /// A file that marks `net0` down starts it down: no address, not up, and no DHCP asked
    /// however long it waits (spec §5.6: `net down` lasts across restarts).
    #[test]
    fn net0_marked_down_starts_down() {
        let (mut stack, mut fake) = up("net0 = down dhcp\n", 0);
        assert!(stack.is_down());
        stack.poll(&mut fake, 0);
        stack.poll(&mut fake, 60 * S);
        assert!(!fake.sent.iter().any(|(c, b, _)| *c == CONN
            && sumi_proto::header::Header::decode(b).unwrap().ordinal == netdev::TRANSMIT));
        let s = net0(&stack, 60 * S);
        assert!(!s.up);
        assert!(s.addr.is_none());
        let (stack, _fake) = up("net0 = down static 10.0.2.15/24\n", 0);
        assert!(stack.frame_addrs().is_empty());
        assert!(!net0(&stack, 0).up);
    }

    /// The `TRANSMIT`s sent on `conn` so far.
    fn transmits(fake: &Fake, conn: u64) -> usize {
        fake.sent
            .iter()
            .filter(|(c, b, _)| {
                *c == conn
                    && sumi_proto::header::Header::decode(b).unwrap().ordinal == netdev::TRANSMIT
            })
            .count()
    }

    /// A driver stuck on a refusal (here a refused `PostRx`) is let go once, as when it is
    /// gone: its connection and pool closed, `net0` and its address kept; the next connection
    /// brings `net0` up again. The pause before the next open doubles with each refusal in a
    /// row (1 s, 2 s, ... at most [`REFUSED_REOPEN_MAX_NS`]) and starts again at 1 s once a
    /// driver brought `net0` up; the line goes through the trouble limit.
    #[test]
    fn refused_driver_is_let_go_and_reopened() {
        let (mut stack, mut fake) = up("net0 = static 10.0.2.15/24\n", 0);
        stack.poll(&mut fake, 0);
        let (post, _, _) = last(&fake, CONN, netdev::POST_RX);
        assert_eq!(stack.take_refused(&mut fake, 0), None);
        stack.driver_message(
            &mut fake,
            &status_reply(&post, sumi_proto::from_error(sumi_abi::Error::Invalid)),
            0,
        );
        stack.take_log();
        assert_eq!(stack.take_refused(&mut fake, 0), Some(REFUSED_REOPEN_NS));
        assert_eq!(
            stack.take_log(),
            ["netd: net0: the driver refused; reopening /dev/net0"]
        );
        assert_eq!(stack.driver(), None);
        let pool = fake.pools_made[0].0;
        assert!(fake.closed.contains(&CONN) && fake.closed.contains(&pool));
        assert_eq!(stack.take_refused(&mut fake, 0), None);
        assert_eq!(stack.frame_addrs(), [[10, 0, 2, 15]]);
        stack.attach(&mut fake, Handle(CONN + 1)).unwrap();
        let (info, _, _) = last(&fake, CONN + 1, netdev::GET_INFO);
        let (attach, _, _) = last(&fake, CONN + 1, netdev::ATTACH_POOL);
        stack.driver_message(&mut fake, &info_reply(&info, true), S);
        stack.driver_message(&mut fake, &status_reply(&attach, OK), S);
        assert!(net0(&stack, S).up);
    }

    /// Refusals in a row back off: 1 s, 2 s, 4 s, ... up to [`REFUSED_REOPEN_MAX_NS`], and a
    /// driver that brings `net0` up starts the count again.
    #[test]
    fn refusals_in_a_row_back_off() {
        let (mut stack, mut fake) = up("net0 = static 10.0.2.15/24\n", 0);
        stack.poll(&mut fake, 0);
        let (post, _, _) = last(&fake, CONN, netdev::POST_RX);
        let refused = status_reply(&post, sumi_proto::from_error(sumi_abi::Error::Invalid));
        stack.driver_message(&mut fake, &refused, 0);
        let mut waits = vec![stack.take_refused(&mut fake, 0).expect("refused")];
        let mut conn = CONN;
        for _ in 1..8 {
            conn += 1;
            stack.attach(&mut fake, Handle(conn)).unwrap();
            let (info, _, _) = last(&fake, conn, netdev::GET_INFO);
            let refused = status_reply(&info, sumi_proto::from_error(sumi_abi::Error::Invalid));
            stack.driver_message(&mut fake, &refused, 0);
            waits.push(stack.take_refused(&mut fake, 0).expect("refused"));
        }
        let s = REFUSED_REOPEN_NS;
        assert_eq!(
            waits,
            [s, 2 * s, 4 * s, 8 * s, 16 * s, 32 * s, 32 * s, 32 * s]
        );
        assert_eq!(*waits.iter().max().unwrap(), REFUSED_REOPEN_MAX_NS);
        conn += 1;
        stack.attach(&mut fake, Handle(conn)).unwrap();
        let (info, _, _) = last(&fake, conn, netdev::GET_INFO);
        let (attach, _, _) = last(&fake, conn, netdev::ATTACH_POOL);
        stack.driver_message(&mut fake, &info_reply(&info, true), S);
        stack.driver_message(&mut fake, &status_reply(&attach, OK), S);
        assert!(net0(&stack, S).up);
        stack.poll(&mut fake, S);
        let (post, _, _) = last(&fake, conn, netdev::POST_RX);
        let refused = status_reply(&post, sumi_proto::from_error(sumi_abi::Error::Invalid));
        stack.driver_message(&mut fake, &refused, S);
        assert_eq!(stack.take_refused(&mut fake, S), Some(s));
    }

    /// A driver that sends garbage in a loop gets [`TROUBLE_LOG_MAX`] lines per window, then
    /// one line counting the rest when the next window starts.
    #[test]
    fn driver_trouble_is_rate_limited() {
        let (mut stack, mut fake) = up("net0 = static 10.0.2.15/24\n", 0);
        stack.take_log();
        for _ in 0..100 {
            stack.driver_message(&mut fake, &[1, 2, 3], S);
        }
        let log = stack.take_log();
        assert_eq!(log.len(), TROUBLE_LOG_MAX as usize);
        assert!(
            log.iter()
                .all(|l| l == "netd: net0: a garbled message from the driver")
        );
        stack.driver_message(&mut fake, &[1, 2, 3], S + TROUBLE_WINDOW_NS);
        assert_eq!(
            stack.take_log(),
            [
                format!(
                    "netd: net0: {} more driver troubles not logged",
                    100 - TROUBLE_LOG_MAX
                ),
                "netd: net0: a garbled message from the driver".to_string(),
            ]
        );
    }

    /// smoltcp asks for a poll at once while it has a frame to send (here DHCP's discover);
    /// with no transmit slot free that would spin, so `poll_at` leaves it to the driver's
    /// `Sent`.
    #[test]
    fn poll_at_does_not_spin_without_a_transmit_slot() {
        let (mut stack, mut fake) = up("", 0);
        while let Some(tx) = phy::Device::transmit(&mut stack.dev.phy(&mut fake), Instant::ZERO) {
            phy::TxToken::consume(tx, 60, |_| ());
        }
        stack.poll(&mut fake, S);
        let at = stack.poll_at(S);
        assert!(at.is_none_or(|a| a > S), "{at:?}");
    }

    /// The DHCP client is parked while `net0` is static or down, so it sends nothing then, and
    /// is put back (asking again) when DHCP is chosen again or `net0` comes back up.
    #[test]
    fn dhcp_client_is_parked_and_unparked() {
        let (mut stack, mut fake) = up("", 0);
        stack.poll(&mut fake, 0);
        assert!(transmits(&fake, CONN) > 0, "DHCP asked");
        let static_ = parse("net0 = static 10.0.2.15/24\n").unwrap();
        stack.reconfigure(static_.get(NET0).unwrap().clone(), S);
        assert!(stack.net0.as_ref().unwrap().dhcp.is_none());
        let before = transmits(&fake, CONN);
        for t in 1..60 {
            stack.poll(&mut fake, t * S);
        }
        assert_eq!(transmits(&fake, CONN), before, "nothing sent while static");
        stack.reconfigure(
            IfaceConf::Dhcp {
                dns: Vec::new(),
                fallback: None,
            },
            60 * S,
        );
        assert!(stack.frame_addrs().is_empty());
        stack.poll(&mut fake, 60 * S);
        assert!(transmits(&fake, CONN) > before, "DHCP asks again");
        stack.set_down(true, 61 * S);
        assert!(stack.net0.as_ref().unwrap().dhcp.is_none());
        let before = transmits(&fake, CONN);
        for t in 62..120 {
            stack.poll(&mut fake, t * S);
        }
        assert_eq!(transmits(&fake, CONN), before, "nothing sent while down");
        stack.set_down(false, 120 * S);
        stack.poll(&mut fake, 120 * S);
        assert!(transmits(&fake, CONN) > before, "DHCP asks again once up");
    }

    /// R5: `Renew` on DHCP resets the DHCP client: the lease held goes (as smoltcp's reset
    /// deconfigures it) and a lease is asked for again at once; the setting is unchanged.
    #[test]
    fn renew_restarts_dhcp() {
        let (mut stack, mut fake) = up("net0 = dhcp\n", 0);
        stack.poll(&mut fake, 0);
        stack.take_lease(
            Lease {
                addr: [10, 0, 2, 15],
                prefix: 24,
                gateway: Some([10, 0, 2, 2]),
                dns: vec![[10, 0, 2, 3]],
                lease_s: 86_400,
            },
            S,
        );
        assert_eq!(stack.frame_addrs(), [[10, 0, 2, 15]]);
        // Whatever the client had due by 30 s is sent first, so what follows at the same
        // instant is the renewal's.
        for t in 2..=30 {
            stack.poll(&mut fake, t * S);
        }
        stack.poll(&mut fake, 30 * S);
        let before = transmits(&fake, CONN);
        stack.take_log();
        assert_eq!(crate::configure::renew(&mut stack, NET0, 30 * S), Ok(()));
        assert!(stack.frame_addrs().is_empty(), "the lease goes");
        assert!(!net0(&stack, 30 * S).dhcp);
        assert!(stack.net0.as_ref().unwrap().dhcp.is_some());
        assert_eq!(stack.net0_conf(), parse("").unwrap().get(NET0).unwrap());
        assert_eq!(stack.take_log(), ["netd: net0 renewing its DHCP lease"]);
        stack.poll(&mut fake, 30 * S);
        assert!(
            transmits(&fake, CONN) > before,
            "a lease is asked for again"
        );
    }

    /// A driver restart keeps `net0`, its addresses and its socket set (NET7); the device
    /// alone starts over on the new connection.
    #[test]
    fn driver_restart_keeps_net0() {
        let (mut stack, mut fake) = up("net0 = static 10.0.2.15/24\n", 0);
        stack.driver_gone(&mut fake);
        assert_eq!(
            stack.take_log(),
            [
                "netd: net0 up, mac 52:54:00:12:34:56",
                "netd: net0 static 10.0.2.15/24",
                "netd: driver gone; reopening /dev/net0"
            ]
        );
        assert!(!net0(&stack, 0).up);
        assert_eq!(stack.frame_addrs(), [[10, 0, 2, 15]]);
        stack.poll(&mut fake, S);
        stack.attach(&mut fake, Handle(CONN + 1)).unwrap();
        let (info, _, _) = last(&fake, CONN + 1, netdev::GET_INFO);
        let (attach, _, _) = last(&fake, CONN + 1, netdev::ATTACH_POOL);
        stack.driver_message(&mut fake, &info_reply(&info, true), S);
        stack.driver_message(&mut fake, &status_reply(&attach, OK), S);
        assert!(net0(&stack, S).up);
        assert_eq!(stack.frame_addrs(), [[10, 0, 2, 15]]);
        assert_eq!(stack.driver(), Some(Handle(CONN + 1)));
    }

    /// `lo`'s addresses: 127.0.0.1/8 and any `/32`s beside it.
    fn lo_addrs(stack: &Stack) -> Vec<(Ipv4, u8)> {
        stack
            .lo
            .iface
            .ip_addrs()
            .iter()
            .map(|c| match c.address() {
                smoltcp::wire::IpAddress::Ipv4(a) => (a.octets(), c.prefix_len()),
            })
            .collect()
    }

    /// R7: a packet to one of `net0`'s addresses leaves by `lo`, which holds that address as a
    /// `/32` beside 127.0.0.1/8 while `net0` holds it: through a static setting, a
    /// reconfiguration, a lease, its loss, the fallback and `Down`. Anything else on `net0`'s
    /// subnet still leaves by `net0`.
    #[test]
    fn own_address_routes_through_lo() {
        const LOOP: (Ipv4, u8) = ([127, 0, 0, 1], 8);
        let fresh = Stack::new(&parse("").unwrap(), 1, 0);
        assert_eq!(lo_addrs(&fresh), [LOOP]);
        let (mut stack, mut fake) = up(
            "net0 = dhcp fallback static 192.168.1.9/16 gateway 192.168.1.1\n",
            0,
        );
        assert_eq!(lo_addrs(&stack), [LOOP]);
        assert_eq!(stack.route([10, 0, 2, 15]), None);
        stack.take_lease(
            Lease {
                addr: [10, 0, 2, 15],
                prefix: 24,
                gateway: Some([10, 0, 2, 2]),
                dns: vec![],
                lease_s: 60,
            },
            S,
        );
        assert_eq!(lo_addrs(&stack), [LOOP, ([10, 0, 2, 15], 32)]);
        assert_eq!(stack.route([10, 0, 2, 15]), Some(Which::Lo));
        assert_eq!(stack.route([127, 0, 0, 1]), Some(Which::Lo));
        assert_eq!(stack.route([127, 9, 9, 9]), Some(Which::Lo));
        assert_eq!(stack.route([10, 0, 2, 2]), Some(Which::Net0));
        assert_eq!(stack.route([8, 8, 8, 8]), Some(Which::Net0));
        // `may_bind` still sees `net0`'s address alone.
        assert_eq!(stack.frame_addrs(), [[10, 0, 2, 15]]);
        stack.lease_lost(2 * S);
        assert_eq!(lo_addrs(&stack), [LOOP]);
        assert_eq!(stack.route([10, 0, 2, 15]), None);
        stack.poll(&mut fake, 2 * S + FALLBACK_AFTER_NS);
        assert_eq!(lo_addrs(&stack), [LOOP, ([192, 168, 1, 9], 32)]);
        assert_eq!(stack.route([192, 168, 1, 9]), Some(Which::Lo));
        assert_eq!(stack.route([10, 0, 2, 15]), Some(Which::Net0));
        let static_ = parse("net0 = static 10.0.2.20/24\n").unwrap();
        stack.reconfigure(static_.get(NET0).unwrap().clone(), 20 * S);
        assert_eq!(lo_addrs(&stack), [LOOP, ([10, 0, 2, 20], 32)]);
        stack.set_down(true, 21 * S);
        assert_eq!(lo_addrs(&stack), [LOOP]);
        assert_eq!(stack.route([10, 0, 2, 20]), None);
        stack.set_down(false, 22 * S);
        assert_eq!(lo_addrs(&stack), [LOOP, ([10, 0, 2, 20], 32)]);
        // A `net0` that starts with a static address gives `lo` its `/32` at once.
        let (stack, _fake) = up("net0 = static 10.0.2.15/24\n", 0);
        assert_eq!(lo_addrs(&stack), [LOOP, ([10, 0, 2, 15], 32)]);
    }

    /// `Iface.driver_restarts` (milestone 3 Task 5) counts the times a driver brought `net0`
    /// up again after the first: 0 at the first, one more for each driver that comes back,
    /// none for a driver that went and has not come back yet; `lo` always shows 0.
    #[test]
    fn driver_restarts_counts_reattach() {
        let (mut stack, mut fake) = up("net0 = static 10.0.2.15/24\n", 0);
        assert_eq!(net0(&stack, 0).driver_restarts, 0);
        for (round, conn) in [(1, CONN + 1), (2, CONN + 2)] {
            let now = round * S;
            stack.driver_gone(&mut fake);
            assert_eq!(net0(&stack, now).driver_restarts, round as u32 - 1);
            stack.poll(&mut fake, now);
            stack.attach(&mut fake, Handle(conn)).unwrap();
            let (info, _, _) = last(&fake, conn, netdev::GET_INFO);
            let (attach, _, _) = last(&fake, conn, netdev::ATTACH_POOL);
            stack.driver_message(&mut fake, &info_reply(&info, true), now);
            assert_eq!(net0(&stack, now).driver_restarts, round as u32 - 1);
            stack.driver_message(&mut fake, &status_reply(&attach, OK), now);
            assert_eq!(net0(&stack, now).driver_restarts, round as u32);
        }
        assert_eq!(stack.interfaces(3 * S)[0].driver_restarts, 0);
    }
}
