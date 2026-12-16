//! Dedicated directory streams. One outstanding request and a fixed
//! number of queued changes per connection. Every name in a stream
//! comes from a successfully authorised directory.
use super::*;
use alloc::collections::VecDeque;
use sumi_proto::dir::watch as w;
use sumi_proto::{BAD_MESSAGE, BUSY, dir::watch::*};
const PER_UID: usize = 8;
const TOTAL: usize = 64;
const BACKLOG: usize = 32;
const MAX_ENTRIES: usize = 512;
#[derive(Default)]
pub(super) struct Watches(BTreeMap<u64, Stream>);
struct Stream {
    node: Node,
    who: Who,
    seq: u64,
    confirmed: u64,
    names: BTreeMap<u64, String>,
    queue: VecDeque<Event>,
    scan: Option<(u64, u64)>,
    overflow: bool,
    revoked: bool,
}
impl Stream {
    fn revoke(&mut self) {
        self.revoked = true;
        self.names.clear();
        self.queue.clear();
        self.scan = None;
    }
    fn emit(&mut self, op: u8, id: u64, name: &str, to: &str) {
        if self.revoked {
            return;
        }
        let Some(next) = self.seq.checked_add(1) else {
            self.revoke();
            return;
        };
        self.seq = next;
        self.scan = None;
        if self.overflow
            || self.queue.len() >= BACKLOG
            || (op == w::CREATE && self.names.len() >= MAX_ENTRIES)
        {
            self.overflow = true;
            self.queue.clear();
            self.names.clear();
            return;
        }
        match op {
            w::CREATE => {
                self.names.insert(id, name.into());
            }
            REMOVE => {
                self.names.remove(&id);
            }
            w::RENAME => {
                self.names.insert(id, to.into());
            }
            _ => {}
        }
        self.queue.push_back(Event {
            seq: next,
            op,
            object: id,
            name: name.into(),
            to: to.into(),
            next: 0,
        });
    }
    fn request(&mut self, q: Request) -> Result<Option<Event>, Status> {
        if self.revoked {
            return Err(denied());
        }
        match q.op {
            SCAN => {
                let offset = usize::try_from(q.cursor).map_err(|_| BAD_MESSAGE)?;
                if offset != 0 && (self.scan != Some((q.seq, q.cursor)) || q.seq != self.seq) {
                    return Err(BUSY);
                }
                let mut out = Event::marker(self.seq, READY);
                if let Some((&id, name)) = self.names.iter().nth(offset) {
                    out.op = ENTRY;
                    out.object = id;
                    out.name = name.clone();
                    if offset + 1 < self.names.len() {
                        out.next = q.cursor + 1;
                    }
                }
                self.scan = Some((self.seq, out.next));
                Ok(Some(out))
            }
            ACK if self.scan == Some((q.seq, 0)) && q.seq == self.seq => {
                self.confirmed = q.seq;
                self.scan = None;
                self.queue.clear();
                self.overflow = false;
                Ok(Some(Event::marker(self.seq, READY)))
            }
            WAIT if q.seq == self.confirmed => {
                if self.overflow {
                    return Ok(Some(Event::marker(self.seq, OVERFLOW)));
                }
                let item = self.queue.pop_front();
                if let Some(ref e) = item {
                    self.confirmed = e.seq;
                }
                Ok(item)
            }
            _ => Err(BUSY),
        }
    }
}
impl<D: Disk> Fs<D> {
    fn watch_access(&mut self, node: Node, who: &Who) -> Result<(), Status> {
        let (v, dir) = in_volume(node, UNSUPPORTED)?;
        self.entry_path(v, dir, who)?;
        self.check(who, node, want::SEARCH | want::READ)?;
        Ok(())
    }
    fn watch_index(&mut self, node: Node) -> Result<BTreeMap<u64, String>, Status> {
        let (v, dir) = in_volume(node, UNSUPPORTED)?;
        let mut names = BTreeMap::new();
        let mut at = 0;
        loop {
            let page = self
                .pool
                .read_dir(v, dir, at, PAGE_ENTRIES)
                .map_err(status)?;
            for e in page.entries {
                if names.len() == MAX_ENTRIES {
                    return Err(NO_SPACE);
                }
                let name = String::from_utf8(e.name).map_err(|_| IO)?;
                if names.insert(e.obj.0, name).is_some() {
                    return Err(IO);
                }
            }
            let Some(next) = page.next else {
                return Ok(names);
            };
            if next <= at {
                return Err(IO);
            }
            at = next;
        }
    }
    pub fn watch(
        &mut self,
        key: u64,
        node: Node,
        who: &Who,
        q: Request,
    ) -> Result<Option<Event>, Status> {
        if !q.valid() {
            return Err(BAD_MESSAGE);
        }
        if q.op == REGISTER {
            if self.watches.0.contains_key(&key) {
                return Err(BUSY);
            }
            if self.watches.0.len() >= TOTAL
                || self
                    .watches
                    .0
                    .values()
                    .filter(|s| s.who.uid == who.uid)
                    .count()
                    >= PER_UID
            {
                return Err(NO_SPACE);
            }
            self.watch_access(node, who)?;
            let names = self.watch_index(node)?;
            self.watches.0.insert(
                key,
                Stream {
                    node,
                    who: who.clone(),
                    seq: 1,
                    confirmed: 1,
                    queue: VecDeque::with_capacity(BACKLOG),
                    names,
                    overflow: false,
                    revoked: false,
                    scan: None,
                },
            );
            return Ok(Some(Event::marker(1, READY)));
        }
        let stream = self.watches.0.get(&key).ok_or(NOT_FOUND)?;
        if stream.revoked || stream.node != node || &stream.who != who {
            return Err(denied());
        }
        let refresh = stream.overflow && q.op == SCAN && q.cursor == 0;
        if self.check(who, node, want::READ | want::SEARCH).is_err() {
            self.unwatch(key);
            return Err(denied());
        }
        let fresh = if refresh {
            Some(self.watch_index(node)?)
        } else {
            None
        };
        let stream = self.watches.0.get_mut(&key).ok_or(NOT_FOUND)?;
        if let Some(names) = fresh {
            stream.names = names;
        }
        stream.request(q)
    }
    pub(crate) fn watch_detach(&mut self, vol: VolId) {
        for s in self.watches.0.values_mut() {
            if matches!(s.node,Node::In{vol:v,..} if v==vol) {
                s.revoke();
            }
        }
    }
    #[cfg(test)]
    pub(crate) fn force_wrap(&mut self, key: u64) {
        self.watches.0.get_mut(&key).unwrap().seq = u64::MAX;
    }
    pub fn retain_watches(&mut self, mut live: impl FnMut(u64) -> bool) {
        self.watches.0.retain(|key, _| live(*key));
    }
    pub fn unwatch(&mut self, key: u64) {
        self.watches.0.remove(&key);
    }
    pub fn watch_ready(&self, key: u64) -> bool {
        self.watches
            .0
            .get(&key)
            .is_none_or(|s| s.revoked || s.overflow || !s.queue.is_empty())
    }
    pub(crate) fn watch_name(&mut self, dir: Node, op: u8, id: ObjId, name: &str, to: &str) {
        for s in self.watches.0.values_mut().filter(|s| s.node == dir) {
            s.emit(op, id.0, name, to);
        }
    }
    pub(super) fn watch_change(&mut self, v: VolId, id: ObjId) {
        for s in self.watches.0.values_mut() {
            if let Node::In { vol, .. } = s.node
                && vol == v
                && let Some(name) = s.names.get(&id.0).cloned()
            {
                s.emit(CHANGE, id.0, &name, "");
            }
        }
    }
    pub(crate) fn watch_removed(&mut self, node: Node) {
        for stream in self.watches.0.values_mut().filter(|s| s.node == node) {
            stream.revoke();
        }
    }
    pub(super) fn watch_check(&mut self, vol: VolId) {
        let mut watchers = core::mem::take(&mut self.watches);
        for s in watchers.0.values_mut() {
            if !s.revoked
                && matches!(s.node,Node::In{vol:v,..} if v==vol)
                && self.watch_access(s.node, &s.who).is_err()
            {
                s.revoke();
            }
        }
        self.watches = watchers;
    }
}
