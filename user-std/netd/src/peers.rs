//! The peers a UDP socket without a listen grant takes datagrams from (phase 11 spec §5.3;
//! invariant NET4), as a stateful firewall keeps them: the [`PEERS_MAX`] most recent address
//! and port pairs it has sent to, the oldest evicted first. `connect` narrows the socket to one
//! peer. A socket bound with a listen grant takes any sender; `netd` does not consult a
//! [`PeerSet`] for it.

use std::collections::VecDeque;

use crate::Ipv4;

/// The most peers one socket remembers.
pub const PEERS_MAX: usize = 64;

/// One UDP socket's peers.
#[derive(Debug, Default)]
pub struct PeerSet {
    /// Oldest first.
    recent: VecDeque<(Ipv4, u16)>,
    /// The one peer of a connected socket.
    connected: Option<(Ipv4, u16)>,
}

impl PeerSet {
    pub fn new() -> PeerSet {
        PeerSet::default()
    }

    /// The socket sent to `addr:port`: it becomes the most recent peer, evicting the oldest
    /// past [`PEERS_MAX`]. A connected socket keeps its one peer.
    pub fn sent_to(&mut self, addr: Ipv4, port: u16) {
        if self.connected.is_some() {
            return;
        }
        let peer = (addr, port);
        if let Some(at) = self.recent.iter().position(|&p| p == peer) {
            self.recent.remove(at);
        }
        self.recent.push_back(peer);
        if self.recent.len() > PEERS_MAX {
            self.recent.pop_front();
        }
    }

    /// Whether a datagram from `addr:port` is taken.
    pub fn admits(&self, addr: Ipv4, port: u16) -> bool {
        match self.connected {
            Some(peer) => peer == (addr, port),
            None => self.recent.contains(&(addr, port)),
        }
    }

    /// Narrows the socket to `addr:port` alone.
    pub fn connect(&mut self, addr: Ipv4, port: u16) {
        self.connected = Some((addr, port));
        self.recent.clear();
    }

    /// How many peers are remembered (1 once connected).
    pub fn len(&self) -> usize {
        if self.connected.is_some() {
            1
        } else {
            self.recent.len()
        }
    }

    /// Whether no peer is remembered.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}
