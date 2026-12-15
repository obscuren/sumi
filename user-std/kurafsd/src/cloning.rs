//! Pair two open connections without accepting an object ID or handing a
//! bearer capability to another filesystem. One outstanding offer per
//! source, one active private stage per pool. Only the opening principal
//! making both requests from the same process can use an offer.
use crate::open::{At, Conn};
use std::collections::BTreeMap;
use sumi_abi::{Error, Stamp};
use sumi_kurafs::Disk;
use sumi_kurafs_serve::{Fs, LiveCopy, Opened};
use sumi_proto::dir::{
    Access,
    cloning::{CLONE, CLONE_SOURCE, CloneTo, MORE, Source},
};
use sumi_proto::{BAD_MESSAGE, BUSY, OK, Status, UNSUPPORTED, from_error, header::Header, kind};
use sumi_ramfs::Who;

const DENIED: Status = from_error(Error::AccessDenied);
const MAX_OFFERS: usize = 64;
// A client that stops submitting work cannot block snapshots indefinitely.
const IDLE_NS: u64 = 60_000_000_000;
type Key = (u64, u64); // kernel pid and caller token
struct Active {
    key: Key,
    source: u64,
    dest: u64,
    mode: u16,
    name: String,
    copy: LiveCopy,
    expires: u64,
}
#[derive(Default)]
pub struct Copies {
    offers: BTreeMap<Key, (u64, u64)>,
    active: Option<Active>,
}

pub struct Request<'a> {
    pub conn: u64,
    pub current: &'a Conn,
    pub others: &'a BTreeMap<u64, Conn>,
    pub sender: &'a Stamp,
    pub monotonic: u64,
    pub bytes: &'a [u8],
    pub handles: usize,
}

impl Copies {
    pub fn deadline(&self) -> Option<u64> {
        self.active.as_ref().map(|a| a.expires)
    }

    pub fn expire(&mut self, t: u64) {
        // Unredeemed offers pin nothing and only need lazy expiry.
        self.offers.retain(|_, (_, until)| *until > t);
        if self.deadline().is_some_and(|until| until <= t) {
            self.active = None;
        }
    }

    pub fn closed(&mut self, conn: u64) {
        self.offers.retain(|_, (src, _)| *src != conn);
        if self
            .active
            .as_ref()
            .is_some_and(|a| a.source == conn || a.dest == conn)
        {
            self.active = None;
        }
    }

    pub fn request<D: Disk>(
        &mut self,
        fs: &mut Fs<D>,
        r: Request<'_>,
        now: u64,
        enabled: bool,
    ) -> Result<(), Status> {
        let h = Header::decode(r.bytes)?;
        if h.txid == 0 || r.handles != 0 || h.flags != 0 || h.status != OK {
            return Err(BAD_MESSAGE);
        }
        if !enabled {
            return Err(UNSUPPORTED);
        }
        self.expire(r.monotonic);
        let expires = r.monotonic.saturating_add(IDLE_NS);
        let c = r.current;
        let At::Tree(node) = c.at else {
            return Err(DENIED);
        };
        if r.sender.pid == 0 || c.access != Access::Normal || c.who != Who::from_stamp(r.sender) {
            return Err(DENIED);
        }
        if node.historical() {
            return Err(if h.ordinal == CLONE_SOURCE {
                UNSUPPORTED
            } else {
                DENIED
            });
        }
        if h.ordinal == CLONE_SOURCE {
            let key = (r.sender.pid, Source::decode(r.bytes)?.token);
            if !c.read || c.kind != kind::FILE {
                return Err(DENIED);
            }
            if self.offers.len() >= MAX_OFFERS
                || self.offers.contains_key(&key)
                || self.offers.values().any(|&(v, _)| v == r.conn)
                || self
                    .active
                    .as_ref()
                    .is_some_and(|a| a.key == key || a.source == r.conn)
            {
                return Err(BUSY);
            }
            self.offers.insert(key, (r.conn, expires));
            return Ok(());
        }
        if h.ordinal != CLONE {
            return Err(BAD_MESSAGE);
        }
        let to = CloneTo::decode(r.bytes)?;
        let key = (r.sender.pid, to.token);
        if c.kind != kind::DIR {
            return Err(DENIED);
        }
        let mut job = if let Some(active) = self.active.as_ref() {
            if active.key != key {
                return Err(BUSY);
            }
            if active.dest != r.conn || active.name != to.name || active.mode != to.mode {
                return Err(DENIED);
            }
            self.active.take().ok_or(DENIED)?
        } else {
            let (source, _) = self.offers.remove(&key).ok_or(DENIED)?;
            let src = r.others.get(&source).ok_or(DENIED)?;
            let At::Tree(file) = src.at else {
                return Err(DENIED);
            };
            if src.access != Access::Normal || src.who != c.who {
                return Err(DENIED);
            }
            let opened = Opened {
                node: file,
                kind: src.kind,
                read: src.read,
                write: src.write,
            };
            let copy = fs.begin_clone(opened, node, to, &c.who, now)?;
            Active {
                key,
                source,
                dest: r.conn,
                name: to.name.to_owned(),
                mode: to.mode,
                copy,
                expires,
            }
        };
        let src = r.others.get(&job.source).ok_or(DENIED)?;
        if src.access != Access::Normal || !src.read || src.who != c.who {
            return Err(DENIED);
        }
        // Stage F installs quota admission here before enabling the public wire.
        if fs.advance_clone(&mut job.copy, now, |_| Ok(()))? {
            return Ok(());
        }
        job.expires = expires;
        self.active = Some(job);
        Err(MORE)
    }
}
