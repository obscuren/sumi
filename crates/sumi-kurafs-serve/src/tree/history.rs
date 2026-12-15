//! History is a separate, read-only view, never an executable-cache key.
use super::*;
use sumi_kurafs::{SnapshotId, SnapshotInfo, SnapshotReader, Stat as Inode};
use sumi_proto::BUSY;

impl Node {
    pub fn historical(self) -> bool {
        matches!(self, Self::History { .. } | Self::Saved { .. })
    }
}

pub fn point_name(s: &SnapshotInfo) -> String {
    let mut name = match s.utc_ns {
        Some(ns) => match sumi_tz::Rule::parse("UTC0") {
            Ok(utc) => {
                let c = utc.calendar((ns / 1_000_000_000) as i64);
                format!(
                    "{:04}-{:02}-{:02}T{:02}-{:02}-{:02}Z",
                    c.year, c.month, c.day, c.hour, c.minute, c.second
                )
            }
            Err(_) => String::from("id"),
        },
        None => String::from("id"),
    };
    if !s.label.is_empty()
        && s.label
            .iter()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
        && let Ok(label) = core::str::from_utf8(&s.label)
    {
        name.push('-');
        name.push_str(label);
    }
    format!("{name}-{}", s.id.number)
}

#[derive(Clone, Debug)]
pub struct FileVersion {
    pub point: SnapshotId,
    pub directory: String,
    pub stat: Inode,
    pub identity: [u8; 16],
}

mod recovery;
pub use recovery::{HistoryPin, RecoveryScope, RestorePlan};
enum State<T> {
    Missing,
    Hidden,
    Present(T),
}
fn visible<T>(r: Result<T, Status>) -> Result<State<T>, Status> {
    match r {
        Err(s) if s == NOT_FOUND || s == NOT_DIR => Ok(State::Missing),
        Err(s) if s == denied() => Ok(State::Hidden),
        Ok(t) => Ok(State::Present(t)),
        Err(s) => Err(s),
    }
}
impl<D: Disk> Fs<D> {
    pub fn pin(&mut self, node: Node) -> Result<Option<SnapshotReader>, Status> {
        match node {
            Node::Saved { point, .. } => self.pool.open_snapshot(point).map(Some).map_err(status),
            _ => Ok(None),
        }
    }

    pub(super) fn view_stat(&mut self, node: Node) -> Result<Inode, Status> {
        match node {
            Node::In { vol, obj } => self.pool.stat(vol, obj).map_err(status),
            Node::Saved { point, obj } => {
                let r = self.pool.open_snapshot(point).map_err(status)?;
                self.pool.snapshot_stat(&r, obj).map_err(status)
            }
            _ => Err(NOT_DIR),
        }
    }
    /// Inodes have no parent pointer. Recover the current relative path
    /// with a bounded stack of directory cookies. A renamed open directory
    /// therefore never reuses authority at its old path.
    pub(super) fn entry_path(
        &mut self,
        v: VolId,
        dir: ObjId,
        who: &Who,
    ) -> Result<Vec<Vec<u8>>, Status> {
        if self.volume_kind(v)?.0 == VolumeKind::Service {
            return Err(NOT_FOUND);
        }
        let live = Node::In { vol: v, obj: dir };
        if !self.check(who, live, want::SEARCH)?.is_dir() {
            return Err(NOT_DIR);
        }
        let mut path = Vec::new();
        if dir == ROOT_OBJ {
            return Ok(path);
        }
        let mut stack = Vec::from([(ROOT_OBJ, Some(0))]);
        let mut bytes = 0;
        while let Some((obj, cursor)) = stack.pop() {
            let Some(cursor) = cursor else {
                if let Some(name) = path.pop() {
                    bytes -= name.len() + 1;
                }
                continue;
            };
            let page = self.pool.read_dir(v, obj, cursor, 1).map_err(status)?;
            stack.push((obj, page.next));
            let Some(e) = page.entries.into_iter().next() else {
                continue;
            };
            if e.kind != ObjKind::Dir {
                continue;
            }
            if stack.iter().any(|(id, _)| *id == e.obj) {
                return Err(IO);
            }
            if bytes + e.name.len() > sumi_proto::PATH_MAX {
                continue;
            }
            bytes += e.name.len() + 1;
            path.push(e.name);
            if e.obj == dir {
                for (id, _) in stack {
                    self.check(who, Node::In { vol: v, obj: id }, want::SEARCH)?;
                }
                return Ok(path);
            }
            stack.push((e.obj, Some(0)));
        }
        Err(NOT_FOUND)
    }
    fn past_dir(&mut self, point: SnapshotId, path: &[Vec<u8>], who: &Who) -> Result<Node, Status> {
        let r = self.pool.open_snapshot(point).map_err(status)?;
        let mut obj = ROOT_OBJ;
        for key in path {
            self.check(who, Node::Saved { point, obj }, want::SEARCH)?;
            obj = self
                .pool
                .snapshot_lookup(&r, obj, key)
                .map_err(status)?
                .ok_or(NOT_FOUND)?;
        }
        let node = Node::Saved { point, obj };
        if !self.check(who, node, want::SEARCH | want::READ)?.is_dir() {
            return Err(NOT_DIR);
        }
        Ok(node)
    }
    pub(super) fn history_child(
        &mut self,
        node: Node,
        name: &str,
        who: &Who,
    ) -> Result<Node, Status> {
        match node {
            Node::In { vol, obj } if name == ".versions" => {
                self.entry_path(vol, obj, who)?;
                Ok(Node::History { vol, dir: obj })
            }
            Node::History { vol, dir } => {
                let path = self.entry_path(vol, dir, who)?;
                let saved = self
                    .pool
                    .snapshots(vol)
                    .map_err(status)?
                    .into_iter()
                    .find(|s| point_name(s) == name)
                    .ok_or(NOT_FOUND)?;
                match visible(self.past_dir(saved.id, &path, who))? {
                    State::Present(n) => Ok(n),
                    _ => Err(NOT_FOUND),
                }
            }
            Node::Saved { point, obj } if name != ".versions" => {
                let r = self.pool.open_snapshot(point).map_err(status)?;
                let obj = self
                    .pool
                    .snapshot_lookup(&r, obj, name.as_bytes())
                    .map_err(status)?
                    .ok_or(NOT_FOUND)?;
                Ok(Node::Saved { point, obj })
            }
            _ => Err(NOT_FOUND),
        }
    }

    pub(super) fn list_points(
        &mut self,
        vol: VolId,
        dir: ObjId,
        who: &Who,
        cursor: u64,
        max: usize,
    ) -> Result<(Vec<Entry>, u64), Status> {
        let path = self.entry_path(vol, dir, who)?;
        let mut skipping = cursor != 0;
        let mut out = Vec::new();
        let mut used = 0;
        for saved in self.pool.snapshots(vol).map_err(status)?.iter().rev() {
            if !matches!(
                visible(self.past_dir(saved.id, &path, who))?,
                State::Present(_)
            ) {
                continue;
            }
            let key = sumi_kurafs::history_cookie(saved.id, dir, self.pool.last_commit());
            if skipping && cursor != key {
                continue;
            }
            skipping = false;
            let name = point_name(saved);
            let n = name.len() + dir::ENTRY_OVERHEAD;
            if used + n > max {
                return if out.is_empty() {
                    Err(invalid())
                } else {
                    Ok((out, key))
                };
            }
            out.push((name, kind::DIR));
            used += n;
        }
        if skipping {
            return Err(BUSY);
        }
        Ok((out, 0))
    }

    fn version_entry(
        &mut self,
        parent: Node,
        name: &str,
        who: &Who,
    ) -> Result<(ObjId, Inode), Status> {
        let file = self.child(parent, name, who)?;
        self.check(who, file, want::READ)?;
        let obj = match file {
            Node::In { obj, .. } | Node::Saved { obj, .. } => obj,
            _ => return Err(NOT_FOUND),
        };
        Ok((obj, self.view_stat(file)?))
    }
    /// Return one visible version and a continuation token. Rebuild
    /// comparisons on every page, including any inaccessible states.
    pub fn versions(
        &mut self,
        parent: Node,
        name: &str,
        who: &Who,
        cursor: u64,
    ) -> Result<(Option<FileVersion>, u64), Status> {
        path::check_name(name)?;
        if name == ".versions" {
            return Err(BAD_PATH);
        }
        let (vol, dir) = in_volume(parent, UNSUPPORTED)?;
        let path = self.entry_path(vol, dir, who)?;
        self.check(who, parent, want::READ | want::SEARCH)?;
        let uuid = self
            .pool
            .volumes()
            .map_err(status)?
            .iter()
            .find(|v| v.id == vol)
            .ok_or(NOT_FOUND)?
            .uuid;
        let mut last = match visible(self.version_entry(parent, name, who))? {
            State::Present(x) => Some(x),
            _ => None,
        };
        let live = last.map(|(o, s)| sumi_kurafs::version_identity(uuid, o, s));
        let revision = self.pool.last_commit();
        let mut skipping = cursor != 0;
        let mut item = None;
        for s in self.pool.snapshots(vol).map_err(status)?.iter().rev() {
            let result = self
                .past_dir(s.id, &path, who)
                .and_then(|d| self.version_entry(d, name, who));
            let value = match visible(result)? {
                State::Missing => {
                    last = None;
                    continue;
                }
                State::Hidden => continue,
                State::Present(v) => v,
            };
            if last == Some(value) {
                continue;
            }
            last = Some(value);
            let key = sumi_kurafs::version_cursor(s.id, dir, revision, who.uid, name, live);
            if skipping && key != cursor {
                continue;
            }
            skipping = false;
            if item.is_some() {
                return Ok((item, key));
            }
            let (obj, stat) = value;
            item = Some(FileVersion {
                point: s.id,
                directory: point_name(s),
                stat,
                identity: sumi_kurafs::version_identity(uuid, obj, stat),
            });
        }
        if skipping {
            return Err(BUSY);
        }
        Ok((item, 0))
    }
}
