//! Recovery operations are relative to the already opened directory.
//! Only a successful exact selection creates a reader.
use super::*;
mod plan;
pub use plan::{RecoveryScope, RestorePlan};
use sumi_proto::kura::recovery::*;
#[derive(Debug, Clone)]
pub struct HistoryPin {
    pub reader: SnapshotReader,
    pub path: String,
    pub anchor: Node,
    pub who: Who,
    pub pid: u64,
    pub touched: u64,
    pub(crate) anchor_path: Vec<Vec<u8>>,
}
impl<D: Disk> Fs<D> {
    pub(crate) fn recovery_stat(
        &mut self,
        node: Node,
        who: &Who,
        uuid: [u8; 16],
    ) -> Result<Item, Status> {
        let attr = self.check(who, node, want::READ)?;
        if attr.is_dir() {
            self.check(who, node, want::SEARCH)?;
        }
        let obj = match node {
            Node::Saved { obj, .. } | Node::In { obj, .. } => obj,
            _ => return Err(UNSUPPORTED),
        };
        let st = self.view_stat(node)?;
        if st.kind == ObjKind::Symlink {
            return Err(UNSUPPORTED);
        }
        Ok(Item {
            identity: sumi_kurafs::version_identity(uuid, obj, st),
            directory: attr.is_dir(),
            size: st.size,
            mode: st.mode,
            uid: st.uid,
            gid: st.gid,
            mtime: st.mtime_ns,
        })
    }
    pub fn browse(
        &mut self,
        anchor: Node,
        who: &Who,
        q: &Browse,
        pin: &mut Option<HistoryPin>,
    ) -> Result<Found, Status> {
        q.validate()?;
        let (vol, dir) = in_volume(anchor, UNSUPPORTED)?;
        let mut out = Found {
            revision: self.pool.last_commit(),
            ..Found::default()
        };
        if matches!(q.action, SELECT | RELEASE) {
            *pin = None;
        }
        if q.action == RELEASE {
            return Ok(out);
        }
        let prefix = self.entry_path(vol, dir, who)?;
        self.check(who, anchor, want::READ | want::SEARCH)?;
        let uuid = self
            .pool
            .volumes()
            .map_err(status)?
            .into_iter()
            .find(|v| v.id == vol)
            .ok_or(NOT_FOUND)?
            .uuid;
        if matches!(q.action, HISTORY | SELECT) {
            out.live = match self.lookup(anchor, &q.path, who) {
                // A live file can hide an older directory. Only the live
                // candidate is absent. Destination traversal stays strict.
                Err(NOT_FOUND | NOT_DIR) => None,
                Err(e) => return Err(e),
                Ok(n) => Some(self.recovery_stat(n, who, uuid)?),
            };
            let mut seek = q.cursor != 0;
            let mut gap = false;
            for s in self.pool.snapshots(vol).map_err(status)?.into_iter().rev() {
                if q.action == SELECT && q.id != s.id.guid {
                    continue;
                }
                let candidate = self
                    .past_dir(s.id, &prefix, who)
                    .and_then(|base| self.lookup(base, &q.path, who))
                    .and_then(|n| self.recovery_stat(n, who, uuid));
                let item = match visible(candidate)? {
                    State::Missing => {
                        gap = true;
                        continue;
                    }
                    State::Hidden => continue,
                    State::Present(v) => v,
                };
                let cursor = sumi_kurafs::version_cursor(
                    s.id,
                    dir,
                    out.revision,
                    who.uid,
                    &q.path,
                    out.live.map(|s| s.identity),
                );
                if seek && q.cursor != cursor {
                    gap = false;
                    continue;
                }
                seek = false;
                if out.saved.is_some() {
                    out.next = cursor;
                    break;
                }
                out.saved = Some(Member {
                    id: s.id.guid,
                    number: s.id.number,
                    cut: s.cut,
                    kind: s.kind as u8,
                    time: s.utc_ns,
                    label: String::from_utf8(s.label).map_err(|_| IO)?,
                    gap,
                    item,
                });
                if q.action == SELECT {
                    *pin = Some(HistoryPin {
                        reader: self.pool.open_snapshot(s.id).map_err(status)?,
                        path: q.path.clone(),
                        anchor,
                        who: who.clone(),
                        pid: 0,
                        touched: 0,
                        anchor_path: prefix,
                    });
                    return Ok(out);
                }
                gap = false;
            }
            if seek {
                return Err(BUSY);
            }
            if q.action == SELECT {
                return Err(NOT_FOUND);
            }
            return Ok(out);
        }
        let held = pin
            .as_ref()
            .filter(|h| {
                h.path == q.path
                    && h.who == *who
                    && h.reader.id().guid == q.id
                    && h.anchor == anchor
                    && h.anchor_path == prefix
            })
            .ok_or(NOT_FOUND)?;
        let base = if q.current {
            anchor
        } else {
            self.past_dir(held.reader.id(), &prefix, who)?
        };
        let node = self
            .lookup(base, &q.path, who)
            .and_then(|n| self.lookup(n, &q.child, who))?;
        let item = self.recovery_stat(node, who, uuid)?;
        out.live = Some(item);
        match q.action {
            STAT => {}
            READ if !item.directory => {
                out.data = self.read(node, q.cursor, CHUNK)?;
            }
            LIST | NAVIGATE if item.directory => {
                let (entries, next) = self.read_dir(node, who, q.cursor, 1024)?;
                for (name, _) in entries {
                    let child = self
                        .child(node, &name, who)
                        .and_then(|n| self.recovery_stat(n, who, uuid));
                    // A directory can be readable even when some children
                    // are private. Only the picker may filter. Comparisons
                    // and plans always require a complete authorised tree.
                    match child {
                        Err(e) if q.action == NAVIGATE && (e == denied() || e == UNSUPPORTED) => {
                            continue;
                        }
                        other => out.entries.push((name, other?)),
                    }
                }
                out.next = next;
            }
            _ => return Err(UNSUPPORTED),
        }
        Ok(out)
    }
}
