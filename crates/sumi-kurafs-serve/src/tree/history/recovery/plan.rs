//! Derive a restore plan only from the scoped connections. During the
//! confirmation wait keep a digest, never an open mutation or reservation.
use super::*;
mod folders;
use sumi_kurafs::purge::binding;
use sumi_kurafs::recovery::{Action, Job, Parent, ResultRow};
use sumi_proto::kura::Id;
pub struct RecoveryScope<'a> {
    pub pin: &'a HistoryPin,
    pub destination: Option<Node>,
    pub home: bool,
}
pub struct RestorePlan {
    pub report: Report,
    request: [u8; 32],
}
fn request_digest(q: &Transaction) -> Result<[u8; 32], Status> {
    // Bound the retained state of an abandoned plan independently of
    // how many individual merge decisions the caller supplied.
    let mut buffer = alloc::vec![0u8;WIRE];
    let n = q.encode(&mut buffer)?;
    Ok(binding(buffer.get(..n).ok_or(sumi_proto::BAD_MESSAGE)?))
}
struct Build<'a> {
    who: &'a Who,
    job: Job,
    report: Report,
    proof: Vec<u8>,
    home: bool,
}
fn join(a: &str, b: &str) -> String {
    if a.is_empty() {
        b.into()
    } else if b.is_empty() {
        a.into()
    } else {
        format!("{a}/{b}")
    }
}
fn prefix(parts: &[Vec<u8>]) -> Result<String, Status> {
    let mut out = String::new();
    for p in parts {
        if !out.is_empty() {
            out.push('/')
        }
        out.push_str(core::str::from_utf8(p).map_err(|_| UNSUPPORTED)?)
    }
    Ok(out)
}
fn scope(uuid: Id, path: &str) -> [u8; 32] {
    let mut b = uuid.to_vec();
    b.extend_from_slice(path.as_bytes());
    binding(&b)
}
fn copied(name: &str, folder: bool, when: &str, n: u16) -> String {
    let (stem, suffix) = match name.rfind('.') {
        Some(i) if !folder && i != 0 && i + 1 < name.len() => name.split_at(i),
        _ => (name, ""),
    };
    let extra = if n == 1 {
        String::new()
    } else {
        format!(" {n}")
    };
    format!("{stem} (restored {when}){extra}{suffix}")
}
fn exclusive_name(
    name: &str,
    folder: bool,
    when: &str,
    mut exists: impl FnMut(&str) -> Result<bool, Status>,
) -> Result<String, Status> {
    for n in 1..=1000 {
        let candidate = copied(name, folder, when, n);
        path::check_name(&candidate)?;
        if !exists(&candidate)? {
            return Ok(candidate);
        }
    }
    Err(EXISTS)
}
fn result(report: &mut Report, r: ResultRow) -> Result<(), Status> {
    report.charge = if r.undo == [0; 16] {
        0
    } else {
        sumi_kurafs::quota::POINT_BYTES
    };
    report.phase = r.phase;
    report.op = r.op;
    report.undo = r.undo;
    report.number = r.number;
    report.time = r.utc;
    report.commit = r.commit;
    report.digest = r.intent;
    report.destination = format!("/{}", core::str::from_utf8(&r.name).map_err(|_| IO)?);
    Ok(())
}
impl Build<'_> {
    fn bind(&mut self, bytes: &[u8]) {
        self.proof.extend((bytes.len() as u64).to_le_bytes());
        self.proof.extend(bytes);
    }
    fn make(
        &mut self,
        parent: Parent,
        name: &str,
        source: Option<ObjId>,
        dir: bool,
        mtime: u64,
    ) -> Result<Parent, Status> {
        if self.job.actions.len() >= sumi_kurafs::recovery::MAX_ACTIONS {
            return Err(NO_SPACE);
        }
        let i = self.report.created as usize;
        self.report.created += 1;
        self.job.actions.push(Action::Make {
            parent,
            name: name.as_bytes().into(),
            source,
            kind: if dir { ObjKind::Dir } else { ObjKind::File },
            mode: if dir { 0o700 } else { 0o600 },
            mtime,
        });
        Ok(Parent::Created(i))
    }
}
impl<D: Disk> Fs<D> {
    fn volume_info(&mut self, v: VolId) -> Result<sumi_kurafs::VolumeInfo, Status> {
        self.pool
            .volumes()
            .map_err(status)?
            .into_iter()
            .find(|x| x.id == v && x.kind == VolumeKind::File)
            .ok_or(NOT_FOUND)
    }
    fn add_guard(&mut self, b: &mut Build<'_>, n: Node) -> Result<Item, Status> {
        let v = match n {
            Node::Saved { point, .. } => point.volume,
            Node::In { vol, .. } => vol,
            _ => return Err(UNSUPPORTED),
        };
        let uuid = self.volume_info(v)?.uuid;
        let item = self.recovery_stat(n, b.who, uuid)?;
        b.bind(&item.identity);
        Ok(item)
    }
    fn allowed_home(&mut self, b: &Build<'_>) -> Result<(), Status> {
        if !b.home {
            return Err(denied());
        }
        let mut own = None;
        for v in self.pool.volumes().map_err(status)? {
            if v.name.starts_with(HOME_PREFIX)
                && v.kind == VolumeKind::File
                && self.pool.stat(v.id, ROOT_OBJ).map_err(status)?.uid == b.who.uid
                && own.replace(v.id).is_some()
            {
                return Err(denied());
            }
        }
        if own != Some(b.job.dest) {
            return Err(denied());
        }
        Ok(())
    }
    fn remove_entry(
        &mut self,
        b: &mut Build<'_>,
        parent: Node,
        name: &str,
        n: Node,
    ) -> Result<(), Status> {
        let (_, obj) = in_volume(n, denied())?;
        let (_, dir) = in_volume(parent, denied())?;
        self.may_change(b.who, parent, n)?;
        let a = self.check(b.who, n, want::READ | want::WRITE)?;
        if a.uid != b.who.uid || a.gid != b.who.gid() || a.mode & 0o7000 != 0 {
            return Err(denied());
        }
        if b.job.actions.len() >= sumi_kurafs::recovery::MAX_ACTIONS {
            return Err(NO_SPACE);
        }
        b.job.actions.push(Action::Remove {
            parent: dir,
            name: name.as_bytes().into(),
            expected: obj,
        });
        b.report.removed += 1;
        Ok(())
    }
    fn matches_live(
        &mut self,
        parent: Node,
        name: &str,
        who: &Who,
    ) -> Result<Option<Node>, Status> {
        match self.child(parent, name, who) {
            Ok(n) => Ok(Some(n)),
            Err(NOT_FOUND) => Ok(None),
            Err(e) => Err(e),
        }
    }
    fn rebuild(
        &mut self,
        s: &RecoveryScope<'_>,
        q: &Transaction,
        op: Id,
        now: u64,
    ) -> Result<(Job, Report), Status> {
        q.validate()?;
        if !matches!(q.action, PLAN | APPLY)
            || q.id != s.pin.reader.id().guid
            || q.path != s.pin.path
        {
            return Err(NOT_FOUND);
        }
        let h = s.pin;
        let who = &h.who;
        let (sv, dir) = in_volume(h.anchor, denied())?;
        if self.entry_path(sv, dir, who)? != h.anchor_path {
            return Err(BUSY);
        }
        self.check(who, h.anchor, want::READ | want::SEARCH)?;
        let base = self.past_dir(h.reader.id(), &h.anchor_path, who)?;
        let rel = join(&q.path, &q.child);
        relative(&rel)?;
        let source = self.lookup(base, &rel, who)?;
        let srcname = join(&prefix(&h.anchor_path)?, &rel);
        let srcvol = self.volume_info(sv)?;
        let scope = scope(srcvol.uuid, &srcname);
        let anchor = s.destination.unwrap_or(h.anchor);
        if s.destination.is_some() != !q.to.is_empty() {
            return Err(denied());
        }
        let (v, dir) = in_volume(anchor, denied())?;
        self.not_sealed(v)?;
        let volume = self.volume_info(v)?;
        let ap = prefix(&self.entry_path(v, dir, who)?)?;
        let mut b = Build {
            who,
            proof: Vec::new(),
            home: s.home,
            report: Report {
                op,
                time: now,
                ..Report::default()
            },
            job: Job {
                source: h.reader.clone(),
                dest: v,
                op,
                uid: who.uid,
                gid: who.gid(),
                now,
                mode: q.mode,
                scope,
                intent: [0; 32],
                actions: Vec::new(),
                name: Vec::new(),
            },
        };
        b.bind(&scope);
        b.bind(&q.id);
        b.bind(&[q.mode, q.flags & OVERWRITE]);
        b.bind(&(q.use_saved.len() as u32).to_le_bytes());
        for s in &q.use_saved {
            b.bind(s.as_bytes());
        }
        b.bind(&volume.uuid);
        b.bind(&who.uid.to_le_bytes());
        let saved = self.add_guard(&mut b, source)?;
        let mut destpath = if q.to.is_empty() {
            rel.as_str()
        } else {
            q.to.as_str()
        };
        let mut name: String = destpath.rsplit('/').next().ok_or(BAD_PATH)?.into();
        destpath = destpath.rsplit_once('/').map_or("", |p| p.0);
        let mut parent = Parent::Live(dir);
        let mut live_parent = Some(anchor);
        self.add_guard(&mut b, anchor)?;
        for part in path::check(destpath, false)? {
            let existing = match live_parent {
                Some(n) => self.matches_live(n, part, who)?,
                None => None,
            };
            if let Some(next) = existing {
                if !self.add_guard(&mut b, next)?.directory {
                    return Err(NOT_DIR);
                }
                parent = Parent::Live(in_volume(next, denied())?.1);
                live_parent = Some(next);
            } else {
                if let Some(d) = live_parent {
                    self.check(who, d, want::SEARCH | want::WRITE)?;
                }
                parent = b.make(parent, part, None, true, now)?;
                b.report.missing += 1;
                live_parent = None;
            }
        }
        if let Some(d) = live_parent {
            self.check(who, d, want::SEARCH | want::WRITE)?;
        }
        if q.mode == AS_COPY && q.to.is_empty() {
            let point = self
                .pool
                .snapshots(sv)
                .map_err(status)?
                .into_iter()
                .find(|p| p.id == h.reader.id())
                .ok_or(NOT_FOUND)?;
            let when = match point.utc_ns {
                Some(t) => {
                    let c = sumi_tz::Rule::parse("UTC0")
                        .map_err(|_| IO)?
                        .calendar((t / 1_000_000_000) as i64);
                    format!(
                        "{:04}-{:02}-{:02} {:02}-{:02}",
                        c.year, c.month, c.day, c.hour, c.minute
                    )
                }
                None => format!("snapshot {}", point.id.number),
            };
            name = exclusive_name(&name, saved.directory, &when, |n| match live_parent {
                Some(d) => Ok(self.matches_live(d, n, who)?.is_some()),
                None => Ok(false),
            })?;
        }
        let dest = join(&ap, &join(destpath, &name));
        if v == sv
            && q.mode == AS_COPY
            && (srcname == dest || dest.starts_with(&format!("{srcname}/")))
        {
            return Err(BAD_PATH);
        }
        let absolute = join(&volume.name, &dest);
        relative(&absolute)?;
        b.bind(absolute.as_bytes());
        b.job.name = absolute.as_bytes().into();
        b.report.destination = format!("/{absolute}");
        let live = match live_parent {
            Some(d) => self.matches_live(d, &name, who)?,
            None => None,
        };
        if live.is_some() && q.mode == AS_COPY {
            return Err(EXISTS);
        }
        let old = live.map(|n| self.add_guard(&mut b, n)).transpose()?;
        if saved.directory || old.is_some_and(|x| x.directory) || q.mode == COMBINE {
            self.tree_actions(
                &mut b,
                folders::Target {
                    name: &name,
                    parent,
                    live_parent,
                    source,
                    live,
                    overwrite: q.flags & OVERWRITE != 0,
                    use_saved: &q.use_saved,
                },
            )?;
        } else if !match (live, old) {
            (Some(node), Some(item)) => {
                self.exact_match(&b, (source, saved), (node, item), &mut (16 << 20))?
            }
            _ => false,
        } {
            if let Some(n) = live {
                self.remove_entry(&mut b, live_parent.ok_or(BUSY)?, &name, n)?;
            }
            let Node::Saved { obj, .. } = source else {
                return Err(UNSUPPORTED);
            };
            b.make(parent, &name, Some(obj), false, saved.mtime)?;
            b.report.bytes = saved.size;
        }
        if b.job.destructive() {
            self.allowed_home(&b)?;
            b.bind(&self.pool.recovery_number(v).map_err(status)?.to_le_bytes());
        }
        b.job.intent = binding(&b.proof);
        b.report.digest = b.job.intent;
        Ok((b.job, b.report))
    }
    pub fn review_restore(
        &mut self,
        s: &RecoveryScope<'_>,
        q: &Transaction,
        mut op: Id,
        now: u64,
    ) -> Result<RestorePlan, Status> {
        if q.action != PLAN {
            return Err(BAD_PATH);
        }
        op[..8].copy_from_slice(&self.pool.last_commit().to_le_bytes());
        let (job, mut report) = self.rebuild(s, q, op, now)?;
        if job.actions.is_empty() {
            report.phase = UNCHANGED
        } else {
            let r = self.pool.preview_recovery(&job).map_err(status)?;
            report.undo = r.undo;
            report.number = r.number;
            if job.destructive() {
                report.charge = sumi_kurafs::quota::POINT_BYTES
            }
        }
        Ok(RestorePlan {
            report,
            request: request_digest(q)?,
        })
    }
    pub fn execute_restore(
        &mut self,
        s: &RecoveryScope<'_>,
        q: &Transaction,
        p: &RestorePlan,
    ) -> Result<Report, Status> {
        let mut prior = q.clone();
        prior.action = PLAN;
        prior.flags &= OVERWRITE;
        prior.op = [0; 16];
        prior.digest = [0; 32];
        if q.action != APPLY
            || p.request != request_digest(&prior)?
            || p.report.op != q.op
            || p.report.digest != q.digest
            || (p.report.missing != 0 && q.flags & PARENTS == 0)
            || (p.report.removed != 0 && q.flags & LOSSES == 0)
        {
            return Err(BUSY);
        }
        let (job, mut report) = self.rebuild(s, q, q.op, p.report.time)?;
        if report.digest != q.digest {
            return Err(BUSY);
        }
        if job.actions.is_empty() {
            report.phase = UNCHANGED;
            return Ok(report);
        }
        let r = self.pool.restore(&job).map_err(status)?;
        self.watch_detach(job.dest);
        result(&mut report, r)?;
        Ok(report)
    }
    pub fn restore_result(
        &mut self,
        anchor: Node,
        who: &Who,
        path: &str,
        op: Id,
    ) -> Result<Report, Status> {
        relative(path)?;
        let (vol, dir) = in_volume(anchor, denied())?;
        self.check(who, anchor, want::READ | want::SEARCH)?;
        let src = self.volume_info(vol)?;
        let s = scope(
            src.uuid,
            &join(&prefix(&self.entry_path(vol, dir, who)?)?, path),
        );
        let row = self
            .pool
            .recovery_result(op, who.uid, s)
            .map_err(status)?
            .ok_or(NOT_FOUND)?;
        let mut out = Report::default();
        result(&mut out, row)?;
        let dest = out.destination.strip_prefix('/').ok_or(IO)?;
        let v = self
            .pool
            .volumes()
            .map_err(status)?
            .into_iter()
            .find(|v| {
                v.kind == VolumeKind::File
                    && dest
                        .strip_prefix(&v.name)
                        .is_some_and(|p| p.starts_with('/'))
            })
            .ok_or(NOT_FOUND)?;
        let suffix = dest
            .strip_prefix(&v.name)
            .and_then(|p| p.strip_prefix('/'))
            .ok_or(IO)?;
        let root = Node::In {
            vol: v.id,
            obj: ROOT_OBJ,
        };
        let (parent, _) = self.parent_of(root, suffix, who)?;
        self.check(who, parent, want::WRITE | want::SEARCH)?;
        Ok(out)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exclusive_naming_stops_at_the_bound_or_first_error() {
        let mut probes = 0;
        let full = exclusive_name("a.txt", false, "T", |_| {
            probes += 1;
            Ok(true)
        });
        assert_eq!(full, Err(EXISTS));
        assert_eq!(probes, 1000);
        let last = exclusive_name("a.txt", false, "T", |s| Ok(!s.ends_with(" 1000.txt"))).unwrap();
        assert_eq!(last, "a (restored T) 1000.txt");
        assert_eq!(exclusive_name("x", false, "T", |_| Err(IO)), Err(IO));
        assert!(exclusive_name(&"x".repeat(255), false, "T", |_| Ok(false)).is_err());
    }
    #[test]
    fn safe_names() {
        assert_eq!(
            copied("notes.txt", false, "T", 2),
            "notes (restored T) 2.txt"
        );
        assert_eq!(copied("a.b.c", false, "T", 1), "a.b (restored T).c");
        assert_eq!(copied(".profile", false, "T", 1), ".profile (restored T)");
        assert_eq!(copied("a.b", true, "T", 1), "a.b (restored T)");
    }
}
