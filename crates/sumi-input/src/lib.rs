//! What an input driver decides above its device's bytes (spec §13.3; review fix round 1),
//! host-tested here so that `sumi-rt`'s `InputServer` and the drivers keep only system calls:
//! - [`Keys`]: which keys are down, so a make of a key already down is an autorepeat (`KEY`
//!   value 2) rather than a press (1).
//! - [`Mouse`]: a movement report as `REL` events and a `BUTTON` event per button that changed.
//! - [`Nodes`]: a driver's input nodes and the connections to them: which open makes a node
//!   connection or a reader, one reader per node (`BUSY` for another), events queued between
//!   flushes, and a drop logged once per episode.
//! - [`layout`]: keyboard layouts (a key and its modifiers to a character), for the consoles'
//!   terminal and `dispd`'s admin box.
//! - [`reader`]: the reading side, what a reader of the events makes of them (a key's name,
//!   mouse motion summed over an interval).
//!
//! Its own crate rather than `sumi-ps2` (a PS/2 byte decoder, which knows nothing of the input
//! protocol) or `sumi-proto` (the wire encoding only): every input driver (virtio-input, USB
//! HID) shares these rules. Nothing here panics on any input; the queue is bounded.
#![no_std]

extern crate alloc;

#[cfg(test)]
extern crate std;

pub mod layout;
pub mod reader;

#[cfg(test)]
mod tests;

use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use core::fmt;

use sumi_abi::Error;
use sumi_proto::dir;
use sumi_proto::input::{BUTTON, InputEvent, KEY, MAX_EVENTS, REL};
use sumi_proto::{BUSY, NOT_FOUND, Status, UNAVAILABLE, UNSUPPORTED, from_error, kind};

/// The most events a node holds for its reader between flushes; more are dropped.
pub const PENDING_MAX: usize = 1024;

/// Which keys are down (usages below 256, HID page 7).
#[derive(Clone, Debug, Default)]
pub struct Keys {
    down: [u64; 4],
}

impl Keys {
    /// No key down.
    pub const fn new() -> Keys {
        Keys { down: [0; 4] }
    }

    /// The `KEY` event for `usage` going down (`down`) or up at `time_ns`: value 1 for a press,
    /// 2 for a make of a key already down (autorepeat), 0 for a release. Usages from 256 up are
    /// not tracked: each make is a press.
    pub fn event(&mut self, usage: u16, down: bool, time_ns: u64) -> InputEvent {
        let was_down = self.is_down(usage);
        if let Some((word, bit)) = Keys::bit(usage) {
            if down {
                self.down[word] |= bit;
            } else {
                self.down[word] &= !bit;
            }
        }
        InputEvent {
            time_ns,
            kind: KEY,
            code: usage,
            value: match (down, was_down) {
                (true, true) => 2,
                (true, false) => 1,
                (false, _) => 0,
            },
        }
    }

    /// Whether `usage` is down.
    pub fn is_down(&self, usage: u16) -> bool {
        Keys::bit(usage).is_some_and(|(word, bit)| self.down[word] & bit != 0)
    }

    fn bit(usage: u16) -> Option<(usize, u64)> {
        let word = usize::from(usage >> 6);
        (word < 4).then(|| (word, 1u64 << (usage & 63)))
    }
}

/// A mouse's buttons, for turning its reports into events.
#[derive(Clone, Debug, Default)]
pub struct Mouse {
    buttons: u8,
}

/// Report bits and the `BUTTON` codes they are: left, right, middle.
const BUTTONS: [(u8, u16); 3] = [(1, 1), (2, 2), (4, 3)];

impl Mouse {
    /// No button held.
    pub const fn new() -> Mouse {
        Mouse { buttons: 0 }
    }

    /// VirtIO sends explicit transitions. The first event after a driver
    /// restart can release a button held across the restart. The display
    /// server still needs that release even if this driver missed the press.
    pub fn virtio_button(&mut self, raw: u16, down: bool, time_ns: u64) -> Option<InputEvent> {
        let &(bit, code) = BUTTONS.get(usize::from(raw.checked_sub(0x110)?))?;
        if down {
            self.buttons |= bit;
        } else {
            self.buttons &= !bit;
        }
        Some(InputEvent {
            time_ns,
            kind: BUTTON,
            code,
            value: i32::from(down),
        })
    }

    /// The axis of [`Mouse::motion`] that a VirtIO relative event is of, and how far it moved.
    pub fn virtio_axis(code: u16, value: i32) -> Option<(usize, i32)> {
        match code {
            0 | 1 => Some((usize::from(code), value)),
            // VirtIO has Linux's `REL_WHEEL`: positive is away from the user.
            // Here positive is toward the user, as a PS/2 mouse says it.
            8 => Some((2, value.saturating_neg())),
            _ => None,
        }
    }

    /// Relative axes at SYN_REPORT after explicit button transitions.
    pub fn motion(&mut self, [x, y, wheel]: [i32; 3], now: u64) -> impl Iterator<Item = InputEvent> + use<> {
        self.events(x, y, wheel, self.buttons, now)
    }

    /// The events of one report at `time_ns`: `REL` x (code 0), y (1) and wheel (2) for each
    /// that is not 0, then a `BUTTON` event for each of left (bit 0, code 1), right (bit 1,
    /// code 2) and middle (bit 2, code 3) that changed since the last report: value 1 pressed,
    /// 0 released. Other bits are ignored.
    pub fn events(
        &mut self,
        dx: i32,
        dy: i32,
        wheel: i32,
        buttons: u8,
        time_ns: u64,
    ) -> impl Iterator<Item = InputEvent> + use<> {
        let event = |kind, code, value| InputEvent {
            time_ns,
            kind,
            code,
            value,
        };
        let mut out = [None; 6];
        for (i, (code, delta)) in [(0, dx), (1, dy), (2, wheel)].into_iter().enumerate() {
            out[i] = (delta != 0).then(|| event(REL, code, delta));
        }
        for (i, (bit, code)) in BUTTONS.into_iter().enumerate() {
            out[3 + i] = ((buttons ^ self.buttons) & bit != 0)
                .then(|| event(BUTTON, code, i32::from(buttons & bit != 0)));
        }
        self.buttons = buttons & 7;
        out.into_iter().flatten()
    }
}

/// Why a node started dropping its reader's events (logged once per episode).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dropping {
    /// [`PENDING_MAX`] events were queued since the last flush.
    Full,
    /// Writing them to the reader failed with this error (its queue is full, its job cannot
    /// pay, …); the reader stays connected.
    Refused(Error),
    /// The device itself had no room for more ([`Nodes::lost`]).
    Device,
}

impl fmt::Display for Dropping {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Dropping::Full => write!(f, "reader is behind; dropping events"),
            Dropping::Refused(e) => write!(f, "reader cannot take events ({e:?}); dropping them"),
            Dropping::Device => write!(f, "the device had no more room; input lost"),
        }
    }
}

/// One ordered write to the reader.
#[derive(Debug, PartialEq, Eq)]
pub enum Batch<'a> {
    Events(&'a [InputEvent]),
    Reset(u64),
}

/// A refused write must not require another IRQ, or retry on every IRQ.
pub const RETRY_NS: u64 = 20_000_000;

/// One input node.
#[derive(Debug)]
struct Node {
    name: &'static str,
    /// Its one reader's connection, if one is connected.
    reader: Option<u64>,
    /// Events pushed since the last flush.
    pending: Vec<InputEvent>,
    /// In a drop episode: from the first dropped event to the next event the reader takes.
    dropping: bool,
    generation: u64,
    // Zero for an immediate barrier, otherwise the earliest retry time.
    reset_at: Option<u64>,
}

impl Node {
    fn invalidate(&mut self, at: u64) {
        self.pending.clear();
        // One generation covers all losses until its barrier is sent.
        if self.reset_at.is_none() {
            self.generation = self.generation.saturating_add(1);
            self.reset_at = Some(at);
        }
    }

    /// Starts a drop episode for `why`, if not in one: what to log.
    fn drop_for(&mut self, why: Dropping) -> Option<(&'static str, Dropping)> {
        (!core::mem::replace(&mut self.dropping, true)).then_some((self.name, why))
    }
}

/// What a connection a driver accepted is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Conn {
    /// A node connection (opened with `NODE` on `outgoing`; what the device manager binds at
    /// the node's path): an empty-path open on it makes a reader of node `usize`.
    Node(usize),
    /// The reader of node `usize`.
    Reader(usize),
}

/// A driver's input nodes and its connections to them (see the module docs).
#[derive(Debug)]
pub struct Nodes {
    nodes: Vec<Node>,
    conns: BTreeMap<u64, Conn>,
}

impl Nodes {
    /// The nodes `names` (node `i` is `names[i]`), without connections.
    pub fn new(names: &[&'static str]) -> Nodes {
        Nodes {
            nodes: names
                .iter()
                .map(|&name| Node {
                    name,
                    reader: None,
                    pending: Vec::new(),
                    dropping: false,
                    generation: 0,
                    reset_at: None,
                })
                .collect(),
            conns: BTreeMap::new(),
        }
    }

    /// Decides an open of `path` with `flags` that would be connection `conn`, which arrived
    /// on `outgoing` (`from` `None`) or on connection `from`: the kind to answer, or the
    /// status to refuse with.
    /// - On `outgoing` (the device manager publishing) the path names a node; on a node
    ///   connection it is empty (the namespace service forwards `/dev/kbd0` as `""`). Else
    ///   `NOT_FOUND`; `UNSUPPORTED` on a reader; `UNAVAILABLE` on a connection it does not know.
    /// - `NODE` makes a node connection, and only on `outgoing` (`ACCESS_DENIED` elsewhere:
    ///   the serving helper's admission refuses it first).
    /// - Otherwise the open makes the node's one reader: `BUSY` while it has one, since
    ///   keystrokes include passwords.
    pub fn open(
        &mut self,
        from: Option<u64>,
        conn: u64,
        path: &str,
        flags: u32,
    ) -> Result<u32, Status> {
        let node = match from {
            None => self
                .nodes
                .iter()
                .position(|n| n.name == path)
                .ok_or(NOT_FOUND)?,
            Some(from) => match self.conns.get(&from) {
                Some(&Conn::Node(i)) if path.is_empty() => i,
                Some(Conn::Node(_)) => return Err(NOT_FOUND),
                Some(Conn::Reader(_)) => return Err(UNSUPPORTED),
                None => return Err(UNAVAILABLE),
            },
        };
        if flags & dir::NODE != 0 {
            if from.is_some() {
                return Err(from_error(Error::AccessDenied));
            }
            self.conns.insert(conn, Conn::Node(node));
            return Ok(kind::SERVICE);
        }
        let n = &mut self.nodes[node];
        if n.reader.is_some() {
            return Err(BUSY);
        }
        n.reader = Some(conn);
        n.generation = 0;
        n.reset_at = None;
        n.pending.clear();
        n.dropping = false;
        self.conns.insert(conn, Conn::Reader(node));
        Ok(kind::SERVICE)
    }

    /// Connection `conn` is gone. A reader's node takes another reader.
    pub fn closed(&mut self, conn: u64) {
        if let Some(Conn::Reader(i)) = self.conns.remove(&conn)
            && let Some(n) = self.nodes.get_mut(i)
            && n.reader == Some(conn)
        {
            n.reader = None;
            n.reset_at = None;
            n.pending.clear();
            n.dropping = false;
        }
    }

    /// Node `node`'s reader, if it has one.
    pub fn reader(&self, node: usize) -> Option<u64> {
        self.nodes.get(node).and_then(|n| n.reader)
    }

    /// Queues `event` for node `node`'s reader until the next [`Nodes::flush`]. Without a
    /// reader it is dropped. With [`PENDING_MAX`] queued it is dropped too: the node's name
    /// and [`Dropping::Full`] if that starts a drop episode (to log).
    pub fn push(&mut self, node: usize, event: InputEvent) -> Option<(&'static str, Dropping)> {
        let n = self.nodes.get_mut(node)?;
        n.reader?;
        if n.pending.len() >= PENDING_MAX {
            n.invalidate(0);
            return n.drop_for(Dropping::Full);
        }
        n.pending.push(event);
        None
    }

    /// The device of node `node` lost input before the driver read it. The reader hears of it
    /// before anything else, and what waits for it goes too: a line without its middle. The
    /// node's name and [`Dropping::Device`] if that starts a drop episode (to log).
    pub fn lost(&mut self, node: usize) -> Option<(&'static str, Dropping)> {
        let n = self.nodes.get_mut(node)?;
        n.reader?;
        n.invalidate(0);
        n.drop_for(Dropping::Device)
    }

    /// Earliest outstanding reset. The driver arms its port wait to this deadline.
    pub fn retry_at(&self) -> Option<u64> {
        self.nodes.iter().filter_map(|n| n.reset_at).min()
    }

    /// A failed data write discards the unsent suffix. A failed reset keeps
    /// both the barrier and subsequent deltas. Only peer closure ends the debt.
    pub fn flush(
        &mut self,
        now: u64,
        mut send: impl FnMut(u64, Batch<'_>) -> Result<(), Error>,
        mut log: impl FnMut(&'static str, Dropping),
    ) {
        for n in &mut self.nodes {
            let Some(reader) = n.reader else { continue };
            if let Some(at) = n.reset_at {
                if at > now {
                    continue;
                }
                match send(reader, Batch::Reset(n.generation)) {
                    Ok(()) => n.reset_at = None,
                    Err(Error::PeerClosed) => {
                        n.pending.clear();
                        n.reset_at = None;
                        continue;
                    }
                    Err(_) => {
                        n.reset_at = Some(now.saturating_add(RETRY_NS));
                        continue;
                    }
                }
            }
            for chunk in n.pending.chunks(MAX_EVENTS) {
                match send(reader, Batch::Events(chunk)) {
                    Ok(()) => n.dropping = false,
                    Err(Error::PeerClosed) => break,
                    Err(e) => {
                        n.invalidate(now.saturating_add(RETRY_NS));
                        if let Some((name, why)) = n.drop_for(Dropping::Refused(e)) {
                            log(name, why);
                        }
                        break;
                    }
                }
            }
            n.pending.clear();
        }
    }
}
