//! Splitting off an extent range touches only two boundary paths. Interior
//! children inside the range move by reference. No old block is retired
//! twice, even if both boundaries descend through the same dirty node.
use super::*;

pub(crate) struct Prefix {
    pub(crate) items: Vec<(Key, Vec<u8>)>,
    pub(crate) done: bool,
}

impl Tree {
    pub(crate) fn extract<D: Disk>(
        &mut self,
        cache: &mut NodeCache,
        store: &mut Store<D>,
        from: Key,
        to: Key,
    ) -> Result<Tree, Error> {
        let root = self.dirty_root(cache, store)?;
        let (live, taken) = self.partition(cache, store, root, None, from..to)?;
        // A live volume always retains at least its root directory.
        if !live {
            return Err(Error::Invalid);
        }
        self.collapse(cache)?;
        let mut other = Tree {
            id: self.id,
            root: taken.ok_or(Error::Invalid)?,
            freed: Vec::new(),
        };
        other.collapse(cache)?;
        Ok(other)
    }

    /// The original cache slot stays with the live side if nonempty.
    fn partition<D: Disk>(
        &mut self,
        cache: &mut NodeCache,
        store: &mut Store<D>,
        at: usize,
        hi: Option<Key>,
        span: core::ops::Range<Key>,
    ) -> Result<(bool, Option<NodeRef>), Error> {
        let (live, taken) = match cache.body_mut(at)? {
            Body::Leaf(items) => {
                let a = items.partition_point(|(k, _)| *k < span.start);
                let b = items.partition_point(|(k, _)| *k < span.end);
                if a == b {
                    return Ok((true, None));
                }
                if a == 0 && b == items.len() {
                    return Ok((false, Some(NodeRef::Dirty(at))));
                }
                (true, Body::Leaf(items.drain(a..b).collect()))
            }
            Body::Interior { level, items } => {
                let level = *level;
                let original = items.clone();
                let mut keep = Vec::new();
                let mut moved = Vec::new();
                for (i, &(lo, child)) in original.iter().enumerate() {
                    let end = original.get(i + 1).map(|e| e.0).or(hi);
                    if lo >= span.end || end.is_some_and(|k| k <= span.start) {
                        keep.push((lo, child));
                    } else if lo >= span.start && end.is_some_and(|k| k <= span.end) {
                        moved.push((lo, child));
                    } else {
                        let c = self.dirty_child(cache, store, at, i, hi)?;
                        let (live, taken) = self.partition(cache, store, c, end, span.clone())?;
                        if live {
                            keep.push((lo, NodeRef::Dirty(c)));
                        }
                        if let Some(taken) = taken {
                            moved.push((lo, taken));
                        }
                    }
                }
                let live = !keep.is_empty();
                if live {
                    *cache.body_mut(at)? = Body::Interior { level, items: keep };
                }
                if moved.is_empty() {
                    return Ok((true, None));
                }
                (
                    live,
                    Body::Interior {
                        level,
                        items: moved,
                    },
                )
            }
        };
        let idx = if live {
            cache.add(Dirty {
                body: taken,
                old: None,
            })
        } else {
            *cache.body_mut(at)? = taken;
            at
        };
        Ok((live, Some(NodeRef::Dirty(idx))))
    }

    /// Consume part of one leaf and prune the empty ancestors in that
    /// path. No merge or sibling reads, including at a height transition.
    pub(crate) fn pop_first<D: Disk>(
        &mut self,
        cache: &mut NodeCache,
        store: &mut Store<D>,
        limit: usize,
    ) -> Result<Prefix, Error> {
        let mut path = Vec::new();
        let mut at = self.dirty_root(cache, store)?;
        let mut hi = None;
        let (items, mut done) = loop {
            if path.len() >= MAX_HEIGHT {
                return Err(Error::Invalid);
            }
            match cache.body_mut(at)? {
                Body::Leaf(v) => {
                    if v.is_empty() {
                        return Err(Error::Invalid);
                    }
                    let items = v.drain(..limit.min(v.len())).collect();
                    break (items, v.is_empty());
                }
                Body::Interior { items, .. } => {
                    let below = items.get(1).map(|e| e.0).or(hi);
                    path.push(at);
                    at = self.dirty_child(cache, store, at, 0, hi)?;
                    hi = below;
                }
            }
        };
        while done {
            let Some(parent) = path.pop() else { break };
            self.freed.extend(cache.take(at)?.old);
            let Body::Interior { items, .. } = cache.body_mut(parent)? else {
                return Err(Error::Invalid);
            };
            if items.is_empty() {
                return Err(Error::Invalid);
            }
            items.remove(0);
            done = items.is_empty();
            at = parent;
        }
        if !done {
            self.collapse(cache)?;
        }
        Ok(Prefix { items, done })
    }

    pub(crate) fn finish_empty(mut self, cache: &mut NodeCache) -> Result<Vec<BlockPtr>, Error> {
        let NodeRef::Dirty(i) = self.root else {
            return Err(Error::Invalid);
        };
        let d = cache.take(i)?;
        let empty = match d.body {
            Body::Leaf(v) => v.is_empty(),
            Body::Interior { items, .. } => items.is_empty(),
        };
        if !empty {
            return Err(Error::Invalid);
        }
        self.freed.extend(d.old);
        Ok(self.freed)
    }
}
