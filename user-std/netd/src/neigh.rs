//! The next hops of `net0` (invariant NET11): where a packet goes next, the Ethernet address of
//! each machine it can go to, and the packets that wait while an address is asked for. No
//! system calls and no smoltcp: [`crate::device`] moves the frames.
//!
//! - **A hop not known** is asked for at once, then once a second, [`ASKS`] times in all. If
//!   nobody answers, what waits for it is dropped and counted, and the next packet starts
//!   again. A hop that was asked for keeps its times even if every packet for it was dropped
//!   meanwhile, so while it is in the table it is asked for at most once a second.
//! - **A known hop** is good for [`LIFETIME_NS`]. If it is used after [`REFRESH_NS`] it is asked
//!   for again, while its address is still used. Without an answer (three asks at most in that
//!   time) it is used to the end of its life and then is like one not known; but packets that
//!   wait only for a transmit slot are still sent to it, however long that takes. At most
//!   [`KNOWN_MAX`] are remembered, beside those with packets waiting. Past that the least
//!   recently used goes, whoever used it.
//! - **Sooner than after a second** a hop is asked for again in two cases. With another network,
//!   gateway or driver the asking starts over. And a hop forgotten to make room is asked for at
//!   once when it is needed: a program that reaches hundreds of machines makes the others ask
//!   again, but their packets wait only for the answer. (If the last ask were remembered, it
//!   could make them wait up to a second, again and again.) That cannot flood the network. To
//!   push out one hop, [`KNOWN_MAX`] others must have answered or been sent to since it was last
//!   used, or in a full table a packet must need a new hop; and to have it asked for again takes
//!   one more packet, for it. Any program can send a broadcast packet for each of those itself.
//! - **Only a hop being asked for** takes an address from an answer. Nothing else that comes in
//!   changes the table, so a forged frame cannot grow it.
//! - **What waits is bounded** per hop and program ([`HELD_PER_HOP`]), per program
//!   ([`HELD_PER_SHARE`], over at most [`HOPS_PER_SHARE`] hops not known) and in all
//!   ([`HELD_TOTAL`]). A program past its own bound loses its own oldest packet. At the total,
//!   the program that holds most loses its oldest.
//! - **The table is bounded** at [`HOPS_MAX`] hops, which takes close to a hundred programs.
//!   Past that a hop is given up early for the new one: of those for which only their asker
//!   waits, one of the program with most hops asked for; if that is the one that sends, a known
//!   hop. So a program that waits for nothing always gets its hop.
//! - **Order.** What is sent to a hop whose packets still wait, for its address or for a
//!   transmit slot, waits behind them.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::Ipv4;
use crate::frames::{self, EVERYONE, Mac};

const NS_PER_S: u64 = 1_000_000_000;
/// How long after an ask the hop is asked for again, or given up.
pub const ASK_EVERY_NS: u64 = NS_PER_S;
/// How often a hop is asked for before it is given up.
pub const ASKS: u32 = 3;
/// From what age on a known hop is asked for again when it is used.
pub const REFRESH_NS: u64 = 30 * NS_PER_S;
/// How long an answer is good for.
pub const LIFETIME_NS: u64 = 60 * NS_PER_S;
/// The most hops whose address is remembered, beside those with packets waiting.
pub const KNOWN_MAX: usize = 256;
/// The most packets of one program waiting for one hop: what a UDP socket and an echo socket
/// can hold together.
pub const HELD_PER_HOP: usize = crate::udp::UDP_PACKETS + crate::echo::ECHO_PACKETS;
/// The most packets of one program waiting.
pub const HELD_PER_SHARE: usize = 64;
/// The most hops not known that one program can have asked for at a time.
pub const HOPS_PER_SHARE: usize = 32;
/// The most hops in the table, known or not.
pub const HOPS_MAX: usize = 4096;
/// The most packets waiting in all: 1.6 MB of frames.
pub const HELD_TOTAL: usize = 1024;

/// Whose a packet is: what waits is counted by it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Share {
    /// A program's, by the app of its stamp, as its sockets are (NET6).
    App(u64),
    /// `netd`'s own: resets, echo replies, and what a socket closed since had sent. Bounded
    /// like a program's.
    Netd,
    /// The DHCP client's, which must reach its server whatever else waits.
    Dhcp,
}

/// The network `net0` is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Net {
    pub addr: Ipv4,
    pub prefix: u8,
    /// A gateway that can be used, if there is one.
    pub gateway: Option<Ipv4>,
}

impl Net {
    /// The bits of an address that tell the machine.
    fn hosts(&self) -> u32 {
        u32::MAX.checked_shr(self.prefix.into()).unwrap_or(0)
    }

    /// Whether `dst` means every machine on the network.
    pub fn is_broadcast(&self, dst: Ipv4) -> bool {
        let all = u32::from_be_bytes(self.addr) | self.hosts();
        dst == [0xff; 4] || (self.prefix < 31 && u32::from_be_bytes(dst) == all)
    }

    /// Whether `a` is on the network.
    pub fn has(&self, a: Ipv4) -> bool {
        (u32::from_be_bytes(self.addr) ^ u32::from_be_bytes(a)) & !self.hosts() == 0
    }

    /// The machine a packet to `dst` goes to next.
    fn next_hop(&self, dst: Ipv4) -> Option<Ipv4> {
        let hop = if self.has(dst) { dst } else { self.gateway? };
        // Our own address is `lo`'s to reach.
        (hop != self.addr).then_some(hop)
    }
}

/// What to do with a packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    /// Send it to this address now.
    Send(Mac),
    /// Give it to [`Neighbours::hold`], for this hop.
    Hold(Ipv4),
    /// There is no way there.
    Nowhere,
}

/// Packets dropped, by reason.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Dropped {
    /// Their hop did not answer.
    pub unanswered: u64,
    /// Too many were waiting.
    pub over: u64,
    /// The address they were sent from went, or the way to their destination.
    pub moved: u64,
}

/// The asking for a hop.
#[derive(Clone, Copy, Debug, Default)]
struct Asks {
    sent: u32,
    last: Option<u64>,
}

impl Asks {
    /// When the next ask, or giving up, is due.
    fn due(&self) -> u64 {
        self.last.map_or(0, |t| t.saturating_add(ASK_EVERY_NS))
    }

    /// Whether an answer at `now` can be to one of them.
    fn open(&self, now: u64) -> bool {
        self.sent > 0 || now < self.due()
    }
}

#[derive(Clone, Copy, Debug)]
struct Known {
    mac: Mac,
    since: u64,
    used: u64,
}

impl Known {
    fn good(&self, now: u64) -> bool {
        now < self.since.saturating_add(LIFETIME_NS)
    }
}

/// A packet waiting: its place in the order of all, and whose it is.
#[derive(Debug)]
struct Held {
    order: u64,
    share: Share,
    frame: Vec<u8>,
}

#[derive(Debug, Default)]
struct Hop {
    known: Option<Known>,
    /// The asks since the hop was last known. A hop has an entry in
    /// [`Neighbours::timers`] exactly while it is being asked for.
    asks: Asks,
    /// While its address is not known: whose [`HOPS_PER_SHARE`] it counts among.
    asker: Option<Share>,
    /// Oldest first.
    held: VecDeque<Held>,
}

impl Hop {
    fn good(&self, now: u64) -> bool {
        self.known.is_some_and(|k| k.good(now))
    }

    /// When it was last used, if it has an address and nothing waits for it.
    fn idle(&self) -> Option<u64> {
        self.known.filter(|_| self.held.is_empty()).map(|k| k.used)
    }

    /// Whether it has an address, and packets that wait only for a transmit slot.
    fn sending(&self) -> bool {
        self.known.is_some() && !self.held.is_empty()
    }

    /// Gives back the room of packets that left.
    fn trim(&mut self) {
        let len = self.held.len();
        if len == 0 {
            self.held = VecDeque::new();
        } else if self.held.capacity() > 8 && self.held.capacity() > 4 * len {
            self.held.shrink_to(2 * len);
        }
    }
}

/// What one program has waiting.
#[derive(Debug, Default)]
struct Use {
    /// Its packets, oldest first, and the hop each waits for.
    held: BTreeMap<u64, Ipv4>,
    /// The hops not known that count as asked for by it.
    hops: usize,
}

/// The table (module docs).
#[derive(Debug, Default)]
pub struct Neighbours {
    net: Option<Net>,
    hops: BTreeMap<Ipv4, Hop>,
    /// The hops being asked for, by when the next step is due.
    timers: BTreeSet<(u64, Ipv4)>,
    /// Hops with an address whose packets wait to be sent.
    answered: VecDeque<Ipv4>,
    shares: BTreeMap<Share, Use>,
    held: usize,
    next_order: u64,
    dropped: Dropped,
}

impl Neighbours {
    pub fn new() -> Neighbours {
        Neighbours::default()
    }

    pub fn net(&self) -> Option<Net> {
        self.net
    }

    /// What was dropped so far. Only the tests read it.
    #[cfg(test)]
    pub fn dropped(&self) -> Dropped {
        self.dropped
    }

    /// The network is `net` now. If that is a change every address is forgotten. What waits is
    /// routed again if its source address is still ours, and dropped otherwise.
    pub fn set_net(&mut self, net: Option<Net>) {
        if self.net == net {
            return;
        }
        self.net = net;
        self.start_over();
    }

    /// Another driver answers: every address is forgotten, and the hops something waits for are
    /// asked for from the start.
    pub fn restart(&mut self) {
        self.start_over();
    }

    /// Forgets every hop, and routes what waits again, within the same bounds.
    fn start_over(&mut self) {
        let net = self.net;
        let hops = std::mem::take(&mut self.hops);
        self.timers.clear();
        self.answered.clear();
        self.shares.clear();
        self.held = 0;
        let mut waiting: Vec<Held> = hops.into_values().flat_map(|h| h.held).collect();
        waiting.sort_by_key(|h| h.order);
        for h in waiting {
            let hop = net.zip(frames::addresses(&h.frame));
            let hop = hop.filter(|(net, (src, _))| *src == net.addr);
            match hop.and_then(|(net, (_, dst))| net.next_hop(dst)) {
                Some(hop) => self.hold(hop, h.share, h.frame, 0),
                None => self.dropped.moved += 1,
            }
        }
    }

    /// Where a packet to `dst` goes. A known hop counts as used, and is asked for again if it
    /// is old enough.
    pub fn route(&mut self, dst: Ipv4, now: u64) -> Route {
        let Some(net) = self.net else {
            return Route::Nowhere;
        };
        if net.is_broadcast(dst) {
            return Route::Send(EVERYONE);
        }
        let Some(ip) = net.next_hop(dst) else {
            return Route::Nowhere;
        };
        let Some(hop) = self.hops.get_mut(&ip) else {
            return Route::Hold(ip);
        };
        let Some(known) = hop.known.as_mut().filter(|k| k.good(now)) else {
            return Route::Hold(ip);
        };
        known.used = now;
        let mac = known.mac;
        if hop.asks.sent == 0 && now >= known.since.saturating_add(REFRESH_NS) {
            self.timers.insert((hop.asks.due(), ip));
        }
        if hop.held.is_empty() {
            Route::Send(mac)
        } else {
            Route::Hold(ip)
        }
    }

    /// Keeps `frame`, a packet of `share`, for `ip`, which is asked for unless it is already;
    /// or drops it, or another, at a bound (module docs).
    pub fn hold(&mut self, ip: Ipv4, share: Share, frame: Vec<u8>, now: u64) {
        let hop = self.hops.get(&ip);
        let waits = hop.is_some_and(|h| h.good(now) || h.sending() || h.asker.is_some());
        if !waits && !self.ask_for(ip, share) {
            self.dropped.over += 1;
            return;
        }
        let mut emptied = false;
        let of_share = |h: &&Held| h.share == share;
        let here = &self.hops[&ip].held;
        if here.iter().filter(of_share).count() >= HELD_PER_HOP {
            let oldest = here.iter().find(of_share).map(|h| h.order);
            emptied |= self.drop_held(share, oldest);
        }
        let count = |s: &Use| s.held.len();
        let own = self.shares.get(&share).map_or(0, count);
        if own >= HELD_PER_SHARE {
            emptied |= self.drop_held(share, None);
        } else if self.held >= HELD_TOTAL {
            // Of two that hold as much, this program.
            let most = self
                .shares
                .iter()
                .max_by_key(|(s, u)| (count(u), **s == share));
            let most = most.map_or(share, |(s, _)| *s);
            emptied |= self.drop_held(most, None);
        }
        let order = self.next_order;
        self.next_order += 1;
        self.shares.entry(share).or_default().held.insert(order, ip);
        self.held += 1;
        if let Some(hop) = self.hops.get_mut(&ip) {
            hop.held.push_back(Held {
                order,
                share,
                frame,
            });
        }
        if emptied {
            self.forget_too_many();
        }
    }

    /// Starts asking for `ip`, whose address is not known, on `share`'s account: `false` if that
    /// is full.
    fn ask_for(&mut self, ip: Ipv4, share: Share) -> bool {
        let asking = self.shares.get(&share).map_or(0, |s| s.hops);
        let full = self.hops.len() >= HOPS_MAX && !self.hops.contains_key(&ip);
        if asking >= HOPS_PER_SHARE || (full && !self.give_up_one(share)) {
            return false;
        }
        self.shares.entry(share).or_default().hops += 1;
        let hop = self.hops.entry(ip).or_default();
        self.timers.remove(&(hop.asks.due(), ip));
        hop.known = None;
        hop.asker = Some(share);
        // A hop asked for less than a second ago is not asked for sooner.
        hop.asks.sent = 0;
        self.timers.insert((hop.asks.due(), ip));
        true
    }

    /// Makes room for a hop of `share` in a full table: of the hops asked for that only their
    /// asker waits for, one of the program with most of all goes, if that has more than `share`.
    /// Without one a known hop goes that nothing waits for. `false` if there is none either.
    fn give_up_one(&mut self, share: Share) -> bool {
        let asking = |s| self.shares.get(&s).map_or(0, |u| u.hops);
        let own = asking(share);
        let alone = self.hops.iter().filter_map(|(&ip, h)| {
            let asker = h.asker?;
            let its_own = h.held.iter().all(|h| h.share == asker);
            its_own.then(|| (asking(asker), ip))
        });
        match alone.filter(|a| a.0 > own).max() {
            Some((_, ip)) => {
                self.dropped.over += self.remove(ip);
                true
            }
            None => self.forget_known(),
        }
    }

    /// Drops the packet `order` of `share`, or its oldest one. Whether it was the last one for a
    /// known hop.
    fn drop_held(&mut self, share: Share, order: Option<u64>) -> bool {
        let Some(account) = self.shares.get(&share) else {
            return false;
        };
        let Some(order) = order.or(account.held.keys().next().copied()) else {
            return false;
        };
        if let Some(ip) = self.forget_held(share, order)
            && let Some(hop) = self.hops.get_mut(&ip)
            && let Ok(at) = hop.held.binary_search_by_key(&order, |h| h.order)
        {
            hop.held.remove(at);
            hop.trim();
            self.dropped.over += 1;
            return hop.known.is_some() && hop.held.is_empty();
        }
        false
    }

    /// Takes the packet `order` off `share`'s account: the hop it waited for.
    fn forget_held(&mut self, share: Share, order: u64) -> Option<Ipv4> {
        let account = self.shares.get_mut(&share)?;
        let ip = account.held.remove(&order)?;
        self.held -= 1;
        self.close_account(share);
        Some(ip)
    }

    /// Takes a hop that is no longer asked for off its asker's account.
    fn forget_hop(&mut self, asker: Option<Share>) {
        if let Some(asker) = asker
            && let Some(account) = self.shares.get_mut(&asker)
        {
            account.hops = account.hops.saturating_sub(1);
            self.close_account(asker);
        }
    }

    fn close_account(&mut self, share: Share) {
        if let Some(a) = self.shares.get(&share)
            && a.hops == 0
            && a.held.is_empty()
        {
            self.shares.remove(&share);
        }
    }

    /// `ip` says its address is `mac`. Whether that was asked for, and so taken.
    pub fn answer(&mut self, ip: Ipv4, mac: Mac, now: u64) -> bool {
        let Some(hop) = self.hops.get_mut(&ip) else {
            return false;
        };
        if !hop.asks.open(now) || !self.timers.remove(&(hop.asks.due(), ip)) {
            return false;
        }
        let asker = hop.asker.take();
        hop.known = Some(Known {
            mac,
            since: now,
            used: now,
        });
        hop.asks.sent = 0;
        if !hop.held.is_empty() && !self.answered.contains(&ip) {
            self.answered.push_back(ip);
        }
        self.forget_hop(asker);
        self.forget_too_many();
        true
    }

    /// Forgets the known hops past [`KNOWN_MAX`] that nothing waits for.
    fn forget_too_many(&mut self) {
        if self.hops.len() <= KNOWN_MAX {
            return;
        }
        let idle = self.hops.values().filter_map(Hop::idle).count();
        for _ in KNOWN_MAX..idle {
            self.forget_known();
        }
    }

    /// Forgets the least recently used known hop that nothing waits for: `false` if there is
    /// none.
    fn forget_known(&mut self) -> bool {
        let idle = self
            .hops
            .iter()
            .filter_map(|(&ip, h)| Some((h.idle()?, ip)));
        let least = idle.min();
        if let Some((_, ip)) = least {
            self.remove(ip);
        }
        least.is_some()
    }

    /// Forgets `ip`, dropping what waits for it: how many packets.
    fn remove(&mut self, ip: Ipv4) -> u64 {
        let Some(hop) = self.hops.remove(&ip) else {
            return 0;
        };
        self.timers.remove(&(hop.asks.due(), ip));
        self.forget_hop(hop.asker);
        for h in &hop.held {
            self.forget_held(h.share, h.order);
        }
        hop.held.len() as u64
    }

    /// Gives up the hops whose time is over, and names the next one to ask for now, if one can
    /// be asked for (`can_ask`). It counts as asked.
    pub fn next_ask(&mut self, now: u64, can_ask: bool) -> Option<Ipv4> {
        let mut from = (0, [0; 4]);
        while let Some(&(due, ip)) = self.timers.range(from..=(now, [0xff; 4])).next() {
            from = (due, ip);
            let Some(hop) = self.hops.get_mut(&ip) else {
                self.timers.remove(&(due, ip));
                continue;
            };
            let over = hop.asks.sent >= ASKS || (hop.asker.is_none() && !hop.good(now));
            if over && (hop.good(now) || hop.sending()) {
                // Used to the end of its life, and until what waits for a slot has left; `sent`
                // keeps it from being asked for again.
                self.timers.remove(&(due, ip));
            } else if over {
                // Nobody answered, or nobody has used it since its life ended.
                self.dropped.unanswered += self.remove(ip);
            } else if can_ask {
                self.timers.remove(&(due, ip));
                hop.asks.sent += 1;
                hop.asks.last = Some(now);
                self.timers.insert((hop.asks.due(), ip));
                return Some(ip);
            } else {
                // The next one: an address after this one.
                match u32::from_be_bytes(ip).checked_add(1) {
                    Some(next) => from = (due, next.to_be_bytes()),
                    None => from = (due + 1, [0; 4]),
                }
            }
        }
        None
    }

    /// The next waiting packet whose hop answered, addressed to it.
    pub fn next_answered(&mut self) -> Option<Vec<u8>> {
        while let Some(&ip) = self.answered.front() {
            if let Some(hop) = self.hops.get_mut(&ip)
                && let Some(known) = hop.known
                && let Some(mut h) = hop.held.pop_front()
            {
                hop.trim();
                let last = hop.held.is_empty();
                self.forget_held(h.share, h.order);
                if last {
                    self.answered.pop_front();
                    self.forget_too_many();
                }
                h.frame[..6].copy_from_slice(&known.mac);
                return Some(h.frame);
            }
            self.answered.pop_front();
        }
        None
    }

    /// When [`Neighbours::next_ask`] has something to do: if none can be asked for (`can_ask`),
    /// the next hop to give up.
    pub fn poll_at(&self, can_ask: bool) -> Option<u64> {
        let given_up = |ip| self.hops.get(ip).is_some_and(|h| h.asks.sent >= ASKS);
        let mut due = self.timers.iter();
        due.find(|(_, ip)| can_ask || given_up(ip)).map(|t| t.0)
    }
}

#[cfg(test)]
mod tests;
