//! Owner notices for file health name the file (owner ruling 2026-12-18).
//!
//! The engine stores only the file's identity (format "Revision 6 health
//! events": volume ID and UUID, object, data generation), never a path.
//! At delivery this module resolves it to the owner's current path under
//! the owner's current rights (design Q9–Q10: "Resolve paths under current
//! rights"), by a bounded walk from the volume's root that lists only
//! directories the owner may read and search (F1, as the `INTEGRITY`
//! request's `ListAndSearch`). The detail is display text: control, bidi
//! and other invisible format characters (`sumi_proto`'s `hidden`) are
//! escaped as `\u{…}` and a backslash as `\\` (as `kura status PATH`
//! prints a path), the notice separator `·` becomes `.` (clients split a
//! notice's text at it), a path longer than [`DETAIL_MAX`] keeps its head
//! and the file's name around an ellipsis,
//! and a file that cannot be resolved (removed, moved out of the owner's
//! reach, a removed or replaced volume, service storage, a walk over its
//! bound) gets the fixed [`UNREACHABLE`] text. Every result passes
//! `Notice` validation, so a queued notice is always delivered and can be
//! acknowledged by its sequence: it never wedges the owner's queue. A
//! Stage 5 notice's stored detail is escaped the same way at delivery
//! ([`stage5_detail`]).
use super::{Dates, Health};
use crate::{Fs, HOME_PREFIX, status, tree::mode_bits};
use alloc::{collections::VecDeque, format, string::String};
use sumi_kurafs::{Disk, NoticeFile, ObjKind, ROOT_OBJ, VolumeKind};
use sumi_proto::{
    Status,
    kura::{
        Notice,
        notice::{DETAIL_MAX, cut_shown, hidden},
    },
};
use sumi_ramfs::{Who, check_mode, want};

/// The detail of a file notice whose file cannot be named. It has no `/`,
/// so clients show the kind's summary alone.
pub const UNREACHABLE: &str = "(file no longer reachable)";
/// Directories and entries one resolution may visit, and the longest
/// directory path it follows.
const WALK_DIRS: usize = 512;
const WALK_ENTRIES: usize = 16_384;
const WALK_PATH: usize = 4096;
const PAGE: usize = 128;
const ELLIPSIS: char = '…';

/// Volumes the tree serves, at their place in every view (`kurafsd`'s
/// nodes); others are not reachable by path.
fn mount(name: &str) -> Option<String> {
    if let Some(home) = name.strip_prefix(HOME_PREFIX) {
        return (!home.is_empty() && !home.contains('/')).then(|| format!("/home/{home}"));
    }
    matches!(name, "sys" | "usr" | "applications" | "etc" | "var").then(|| format!("/{name}"))
}

/// The longest prefix of `s` of at most `max` bytes, on a character boundary.
fn head(s: &str, max: usize) -> &str {
    let mut end = max.min(s.len());
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s.get(..end).unwrap_or_default()
}

/// The longest suffix of `s` of at most `max` bytes, on a character boundary.
fn tail(s: &str, max: usize) -> &str {
    let mut start = s.len().saturating_sub(max);
    while !s.is_char_boundary(start) {
        start += 1;
    }
    s.get(start..).unwrap_or_default()
}

/// `s` made safe to show: [`hidden`] characters as `\u{…}`, a backslash as
/// `\\` (so an escape is never ambiguous) and `·`, the panel's field
/// separator, as `.` (a name must not split its text).
fn shown(s: &str) -> String {
    let mut clean = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '·' => clean.push('.'),
            '\\' => clean.push_str("\\\\"),
            c if hidden(c) => clean.push_str(&format!("\\u{{{:x}}}", c as u32)),
            c => clean.push(c),
        }
    }
    clean
}

/// The detail for a Stage 5 notice: its stored detail (an optional path
/// of at most 160 bytes, or empty) escaped as a file notice's is, so it
/// passes `Notice` validation and shows no hidden character. A path the
/// escapes make too long is shortened as [`notice_detail`] does; any
/// other detail is cut at [`DETAIL_MAX`] bytes. Defence in depth: no
/// detail the service writes needs it today (a clean's path allows only
/// plain ASCII, a purge's detail is empty, and the ledger refuses control
/// characters), so only a crafted ledger could reach it.
pub fn stage5_detail(stored: &str) -> String {
    if stored.starts_with('/') && stored.len() > 1 {
        return notice_detail(Some(stored));
    }
    cut_shown(&shown(stored), DETAIL_MAX).into()
}

/// The detail for a file notice: `path` made safe to show, or
/// [`UNREACHABLE`]. Always non-blank, at most [`DETAIL_MAX`] bytes and
/// free of control characters.
pub fn notice_detail(path: Option<&str>) -> String {
    let Some(path) = path.filter(|p| p.starts_with('/') && p.len() > 1) else {
        return UNREACHABLE.into();
    };
    let clean = shown(path);
    if clean.len() <= DETAIL_MAX {
        return clean;
    }
    let (dir, name) = clean.rsplit_once('/').unwrap_or(("", &clean));
    let mid = ELLIPSIS.len_utf8();
    // Keep the volume's head and the whole name: "/home/me/…/name".
    let room = DETAIL_MAX.saturating_sub(name.len() + mid + 2);
    if name.len() + mid + 2 < DETAIL_MAX {
        let kept = head(dir, room);
        let kept = kept.rsplit_once('/').map_or("", |(k, _)| k);
        return format!("{kept}/{ELLIPSIS}/{name}");
    }
    // A name too long alone keeps its start and its end (the extension).
    let room = DETAIL_MAX - 2 * mid - 2;
    let front = head(name, room / 2);
    let back = tail(name, room - front.len());
    format!("/{ELLIPSIS}/{front}{ELLIPSIS}{back}")
}

impl<D: Disk> Fs<D> {
    /// `kura::NOTICE` on the owner's personal `/home` connection. A zero
    /// `id` fetches the oldest notice; any other acknowledges it (Stage 5
    /// protocol). `now` is the raw clock: it dates Stage 5's own commits
    /// (the sync before an unheld acknowledgement, a login's space warning and a
    /// Stage 5 notice's acknowledgement), as before Stage 6. `wall`, the
    /// validated time (zero when unset), dates only a file-health
    /// acknowledgement, a health commit. An owed acknowledgement is dated by
    /// the clocks of the turn that applies it. `mono` is the monotonic clock.
    /// `held` says a hold (K-I2) is in force: an acknowledgement is
    /// then owed, not published (K-I2, K-I3). A notice whose
    /// acknowledgement is owed is skipped for the owner's next one.
    pub fn notice_reply(
        &mut self,
        health: &mut Health,
        who: &Who,
        id: u64,
        clocks: (u64, u64, u64),
        held: bool,
    ) -> Result<Notice, Status> {
        let (now, wall, mono) = clocks;
        if id != 0 {
            // A held acknowledgement only checks the in-memory queue.
            // Leave unrelated edits to their own sync or commit deadline.
            if !held {
                self.sync(now)?;
            }
            let dates = Dates { raw: now, wall };
            health
                .acknowledge(&mut self.pool, (who.uid, id), held, mono, dates)
                .map_err(status)?;
            return Ok(Notice::default());
        }
        // Only a foreground login fetch may discover a new quota warning
        // (Stage 5). Neither ALERT nor an acknowledgement comes through here.
        let Some(mut a) = self.pool.login_notice(who.uid, now).map_err(status)? else {
            return Ok(Notice::default());
        };
        // At most `ACKS` owed acknowledgements to step over.
        while health.acknowledged(who.uid, a.seq) {
            let Some(next) = self.pool.notice_after(who.uid, a.seq) else {
                return Ok(Notice::default());
            };
            a = next;
        }
        let (number, detail) = match self.pool.notice_file(who.uid, a.seq) {
            Some(file) => (0, notice_detail(self.notice_path(file, who).as_deref())),
            None => (
                a.number,
                stage5_detail(self.pool.notice_detail(who.uid, a.seq)),
            ),
        };
        Ok(Notice {
            id: a.seq,
            kind: a.reason as u8,
            number,
            utc: a.utc,
            detail,
        })
    }

    /// The owner's current path to `file`, or None (module header).
    pub fn notice_path(&mut self, file: NoticeFile, who: &Who) -> Option<String> {
        self.walk(file, who, (WALK_DIRS, WALK_ENTRIES))
    }

    /// As [`Fs::notice_path`], visiting at most `limits` directories and entries.
    pub(super) fn walk(
        &mut self,
        file: NoticeFile,
        who: &Who,
        limits: (usize, usize),
    ) -> Option<String> {
        let vol = file.volume;
        let volume = self
            .pool
            .volumes()
            .ok()?
            .into_iter()
            .find(|v| v.id == vol)?;
        if volume.uuid != file.uuid || volume.kind != VolumeKind::File {
            return None;
        }
        let prefix = mount(&volume.name)?;
        let stat = self.pool.stat(vol, file.object).ok()?;
        if stat.kind != ObjKind::File || stat.uid != who.uid {
            return None;
        }
        let mut queue = VecDeque::from([(ROOT_OBJ, String::new())]);
        let (mut dirs, mut entries) = (0, 0);
        while let Some((dir, path)) = queue.pop_front() {
            dirs += 1;
            if dirs > limits.0 {
                return None;
            }
            let d = self.pool.stat(vol, dir).ok()?;
            let rights = want::READ | want::SEARCH;
            if !check_mode(
                who.uid,
                &who.groups,
                d.uid,
                d.gid,
                mode_bits(d.mode),
                rights,
            ) {
                continue;
            }
            let mut cookie = 0;
            loop {
                let page = self.pool.read_dir(vol, dir, cookie, PAGE).ok()?;
                for e in page.entries {
                    entries += 1;
                    if entries > limits.1 {
                        return None;
                    }
                    let Ok(name) = core::str::from_utf8(&e.name) else {
                        continue;
                    };
                    if e.obj == file.object {
                        return Some(format!("{prefix}{path}/{name}"));
                    }
                    // A directory past the visit budget would end the walk unfound
                    // anyway, so the queue never outgrows that budget.
                    if e.kind == ObjKind::Dir
                        && path.len() + name.len() < WALK_PATH
                        && dirs + queue.len() < limits.0
                    {
                        queue.push_back((e.obj, format!("{path}/{name}")));
                        #[cfg(test)]
                        QUEUED.with(|q| q.set(q.get().max(queue.len())));
                    }
                }
                match page.next {
                    Some(next) => cookie = next,
                    None => break,
                }
            }
        }
        None
    }
}

#[cfg(test)]
std::thread_local! {
    /// Tests only: the most directories one walk held queued.
    pub(super) static QUEUED: core::cell::Cell<usize> = const { core::cell::Cell::new(0) };
}
