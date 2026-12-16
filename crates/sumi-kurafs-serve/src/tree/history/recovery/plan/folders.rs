//! Plan from a bounded inventory of both trees. Names, not directory
//! cookies, pair the sides. A parent always sorts before its children.
use super::*;
use alloc::collections::BTreeMap;
#[derive(Clone, Copy)]
struct Leaf {
    node: Node,
    item: Item,
}
type Inventory = BTreeMap<String, Leaf>;
pub(super) struct Target<'a> {
    pub name: &'a str,
    pub parent: Parent,
    pub live_parent: Option<Node>,
    pub source: Node,
    pub live: Option<Node>,
    pub overwrite: bool,
    pub use_saved: &'a [String],
}
fn split<'a>(path: &'a str, root: &'a str) -> (&'a str, &'a str) {
    if path.is_empty() {
        ("", root)
    } else {
        path.rsplit_once('/').unwrap_or(("", path))
    }
}
impl<D: Disk> Fs<D> {
    fn inventory(&mut self, root: Node, b: &mut Build<'_>) -> Result<Inventory, Status> {
        let mut out = Inventory::new();
        let mut todo = alloc::vec![(String::new(), root)];
        let mut storage = 0usize;
        while let Some((path, node)) = todo.pop() {
            b.bind(path.as_bytes());
            let item = self.add_guard(b, node)?;
            if item.directory {
                let mut cursor = 0;
                loop {
                    let page = match node {
                        Node::In { vol, obj } => self.pool.read_dir(vol, obj, cursor, 128),
                        Node::Saved { obj, .. } => {
                            self.pool.snapshot_read_dir(&b.job.source, obj, cursor, 128)
                        }
                        _ => return Err(UNSUPPORTED),
                    }
                    .map_err(status)?;
                    for entry in page.entries {
                        let name = String::from_utf8(entry.name).map_err(|_| UNSUPPORTED)?;
                        relative(&name)?;
                        let child = join(&path, &name);
                        storage += child.len() + 128;
                        if storage > 2 << 20
                            || out.len() + todo.len() + 2 > sumi_kurafs::recovery::MAX_ACTIONS
                            || b.job.name.len() + 1 + child.len() >= sumi_proto::PATH_MAX
                        {
                            return Err(NO_SPACE);
                        }
                        let next = match node {
                            Node::In { vol, .. } => Node::In {
                                vol,
                                obj: entry.obj,
                            },
                            Node::Saved { point, .. } => Node::Saved {
                                point,
                                obj: entry.obj,
                            },
                            _ => return Err(UNSUPPORTED),
                        };
                        todo.push((child, next));
                    }
                    match page.next {
                        Some(n) if n > cursor => cursor = n,
                        None => break,
                        _ => return Err(IO),
                    }
                }
            }
            if out.insert(path, Leaf { node, item }).is_some() {
                return Err(IO);
            }
        }
        Ok(out)
    }
    fn equal_payload(&mut self, a: Leaf, b: Leaf, budget: &mut u64) -> Result<bool, Status> {
        if a.item.directory != b.item.directory {
            return Ok(false);
        }
        if a.item.directory || a.item.identity == b.item.identity {
            return Ok(true);
        }
        if a.item.size != b.item.size {
            return Ok(false);
        }
        *budget = budget.checked_sub(a.item.size).ok_or(NO_SPACE)?;
        let mut offset = 0;
        while offset < a.item.size {
            let n = (a.item.size - offset).min(16384) as usize;
            let x = self.read(a.node, offset, n)?;
            let y = self.read(b.node, offset, n)?;
            if x.len() != n || y.len() != n {
                return Err(IO);
            }
            if x != y {
                return Ok(false);
            }
            offset += n as u64;
        }
        Ok(true)
    }
    pub(super) fn exact_match(
        &mut self,
        b: &Build<'_>,
        (source, saved): (Node, Item),
        (node, live): (Node, Item),
        budget: &mut u64,
    ) -> Result<bool, Status> {
        // An untouched entry already matches. A recreated object has a
        // new identity and the safe metadata assigned by Build::make.
        if saved == live {
            return Ok(true);
        }
        if live.mtime != saved.mtime
            || live.uid != b.job.uid
            || live.gid != b.job.gid
            || live.mode != if saved.directory { 0o700 } else { 0o600 }
            || !self.equal_payload(
                Leaf {
                    node: source,
                    item: saved,
                },
                Leaf { node, item: live },
                budget,
            )?
        {
            return Ok(false);
        }
        if saved.directory {
            return Ok(true);
        }
        let (Node::Saved { obj: src, .. }, Node::In { vol, obj }) = (source, node) else {
            return Err(UNSUPPORTED);
        };
        self.pool
            .recovery_layout_matches(&b.job.source, src, vol, obj, saved.size)
            .map_err(status)
    }

    pub(super) fn tree_actions(&mut self, b: &mut Build<'_>, t: Target<'_>) -> Result<(), Status> {
        let merge = b.job.mode == COMBINE;
        b.bind(b"saved");
        let saved = self.inventory(t.source, b)?;
        b.bind(b"live");
        let current = match t.live {
            Some(n) => self.inventory(n, b)?,
            None => Inventory::new(),
        };
        let mut budget = 16 << 20;
        if merge
            && (!saved.get("").is_some_and(|x| x.item.directory)
                || !current.get("").is_some_and(|x| x.item.directory))
        {
            return Err(NOT_DIR);
        }
        if !merge {
            let mut unchanged = saved.len() == current.len();
            if unchanged {
                for (key, s) in &saved {
                    let Some(c) = current.get(key) else {
                        unchanged = false;
                        break;
                    };
                    if !self.exact_match(b, (s.node, s.item), (c.node, c.item), &mut budget)? {
                        unchanged = false;
                        break;
                    }
                }
            }
            if unchanged {
                return Ok(());
            }
            // Exact replacement displaces the entire live tree, including
            // entries absent from the source. Refuse even a single missing right.
            for (path, leaf) in current.iter().rev() {
                let (parent, name) = split(path, t.name);
                let d = if path.is_empty() {
                    t.live_parent.ok_or(BUSY)?
                } else {
                    current.get(parent).ok_or(IO)?.node
                };
                self.remove_entry(b, d, name, leaf.node)?;
            }
        }
        let mut overrides = 0;
        let mut parents = BTreeMap::<String, Parent>::new();
        for (path, leaf) in &saved {
            let (parent, name) = split(path, t.name);
            let destination = if path.is_empty() {
                t.parent
            } else if let Some(p) = parents.get(parent) {
                *p
            } else {
                // A kept file-vs-directory conflict suppresses the entire saved branch.
                if !merge {
                    return Err(IO);
                }
                continue;
            };
            if merge && let Some(old) = current.get(path) {
                if leaf.item.directory && old.item.directory {
                    parents.insert(path.clone(), Parent::Live(in_volume(old.node, denied())?.1));
                    continue;
                }
                if leaf.item.directory != old.item.directory {
                    b.report.skipped += 1;
                    continue;
                }
                if self.equal_payload(*leaf, *old, &mut budget)? {
                    continue;
                }
                if t.use_saved.binary_search(path).is_ok() {
                    overrides += 1;
                } else if !t.overwrite {
                    b.report.skipped += 1;
                    continue;
                }
                self.remove_entry(b, current.get(parent).ok_or(IO)?.node, name, old.node)?;
            }
            if let Parent::Live(obj) = destination {
                self.check(
                    b.who,
                    Node::In {
                        vol: b.job.dest,
                        obj,
                    },
                    want::WRITE | want::SEARCH,
                )?;
            }
            let Node::Saved { obj, .. } = leaf.node else {
                return Err(IO);
            };
            let created = b.make(
                destination,
                name,
                Some(obj),
                leaf.item.directory,
                leaf.item.mtime,
            )?;
            if leaf.item.directory {
                parents.insert(path.clone(), created);
            } else {
                b.report.bytes = b.report.bytes.checked_add(leaf.item.size).ok_or(NO_SPACE)?;
            }
        }
        if overrides != t.use_saved.len() {
            return Err(BUSY);
        }
        Ok(())
    }
}
