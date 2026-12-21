//! [`execute`]: staging, verification, the completion record and publication, batch by batch.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use super::damage::{Damage, show_path};
use super::dest::{DestFault, Destination, FileOwner, NewFile};
use super::names::{
    DAMAGE_SUFFIX, FOLDER_SLOTS, Limit, MAX_NUMBER, Own, PARTIAL_SUFFIX, numbered, pair_base,
    record_name, staging_name,
};
use super::plan::{DirPlan, Kind, Prepared, lost, soft, staged_ok};
use super::record::{self, Artifact, MAX_RECORD, Record};
use super::source::{Source, SourceFault, scratch};
use super::{
    Collisions, FileReport, Job, Outcome, Planned, Progress, Refusal, Report, State, Stop, Watch,
};

/// Staging numbers a reservation holds beyond two per file (names taken by someone else).
const RESERVE_SLACK: u64 = 64;
/// A reservation with fewer numbers left is renewed before the next staging file: a pair
/// takes two, and a name someone else took costs one more each.
const LOW_NUMBERS: u64 = 4;

/// What a record is written for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RecordKind {
    /// Before a batch's renames, or before staging: it reserves the next staging numbers.
    Next,
    /// A cancel: every published file, nothing reserved, the job not done.
    Cancelled,
    /// The job's end: closed, nothing reserved.
    Done,
}

/// A watch that never stops a job and ignores progress.
struct Quiet;

impl Watch for Quiet {}

/// Why one file, or the whole job, did not go on.
enum Fail {
    File(Outcome),
    Stop(Stop),
}

impl From<Stop> for Fail {
    fn from(s: Stop) -> Self {
        Fail::Stop(s)
    }
}

fn dest_fail(f: DestFault) -> Fail {
    if f.ends_writing() {
        Fail::Stop(lost(f))
    } else if f == DestFault::NoSpace {
        Fail::File(Outcome::NoSpace)
    } else if f == DestFault::TooLarge {
        Fail::File(Outcome::Refused(Refusal::TooLarge))
    } else {
        Fail::File(Outcome::DestinationError(f))
    }
}

fn src_fail(f: SourceFault) -> Fail {
    if f.stops_job() {
        Fail::Stop(Stop::SourceLost(f))
    } else {
        Fail::File(Outcome::SourceError(f))
    }
}

/// A file staged in the job folder and not yet published.
struct Staged<Dir> {
    /// Index in the pinned selection, for final attribute verification.
    index: usize,
    /// Its line in the report.
    line: usize,
    /// Its final directory.
    dir: Dir,
    entry: record::Entry,
    /// The full mode a complete file is published with, when its staging copy was made
    /// without some of it (its set-id bits; [`Destination::publish`]).
    keep_mode: Option<u32>,
}

/// The set-user-id and set-group-id bits: never on a copy that is not yet complete and
/// verified, nor on a partial copy (the coordinator's direction of 2026-12-20).
const SET_ID: u32 = 0o6000;

struct Exec<'a, S: Source, D: Destination> {
    src: &'a mut S,
    dest: &'a mut D,
    job: &'a Job,
    own: Own,
    watch: &'a mut dyn Watch,
    progress: Progress,
    target: Option<D::Dir>,
    /// The job folder (staging files and records).
    jobdir: Option<D::Dir>,
    handles: BTreeMap<Vec<String>, D::Dir>,
    dirs: BTreeMap<Vec<String>, DirPlan<D::Dir>>,
    /// The next staging number, and the end of the reservation it is taken from.
    seq: u64,
    reserve_to: u64,
    /// The files a batch takes now (see [`Exec::next_limit`]).
    limit: usize,
    /// Entries of the job folder that are not this run's: records and files left.
    folder_used: usize,
    generation: u64,
    /// This job's record files on the disk.
    records: Vec<String>,
    /// Every file published so far (the earlier runs' included), as the next record names it.
    published: Vec<record::Entry>,
    /// The bytes their entries take in a record.
    published_len: u64,
    /// Recovery records must fit the tighter guest decoder budget.
    recovery: bool,
    batch: Vec<Staged<D::Dir>>,
    batch_bytes: u64,
    /// The bytes the batch's entries take in a record, kept as it grows (staging checks it
    /// for every file).
    batch_len: u64,
    report: Report,
}

/// Carries out a plan on the same destination, then closes it.
///
/// It makes the missing target directories and writes a record reserving the
/// first batch's staging numbers. Recovery plans ([`super::prepare_verified`])
/// leave all files found in the job folder in place. Each planned file is then, in job
/// order: checked to fit ([`Destination::check_fits`]) with the next two records' room kept
/// besides (`NoSpace` for that file alone if not: K-E2), streamed from the source into a
/// staging file in the target (holes and unreadable ranges as zeros), its digest kept.
/// Damage leaves the file out unless the job is best effort, which stages its
/// `.damage.txt` too. At the end of each batch: a
/// flush; every staging file read back through the same volume and compared with the digest
/// (a mismatch is removed, [`Outcome::VerifyFailed`]); a new record naming every file so far,
/// reserving the next batch's staging numbers, flushed, read back, and this run's older
/// records removed; each file renamed to its final name (a partial
/// pair's report first); a flush; the published bytes and metadata checked
/// under their final names. Then a last record marks the job closed.
///
/// A file's own failure is its outcome and the job goes on; the loss of either disk, or no
/// room for the record, stops it with every file not reached [`Outcome::NotAttempted`]. The
/// destination is closed unless it was lost or found damaged; a failed close is
/// [`Stop::CloseFailed`]. [`execute_watched`] adds cancel and progress.
pub fn execute<S: Source, D: Destination>(
    src: &mut S,
    dest: D,
    job: &Job,
    prep: Prepared<D::Dir>,
) -> Report {
    execute_watched(src, dest, job, prep, &mut Quiet)
}

/// [`execute`], asking `watch` before each file and each chunk whether to stop, and telling it
/// the progress after each.
///
/// A stop asked for ([`Watch::should_stop`]) drops the file being copied, then verifies,
/// records and publishes what is staged, as at a batch's end, and closes the disk cleanly:
/// [`Stop::Cancelled`], every file published counted, every other
/// [`Outcome::NotAttempted`]. A later run of the same job resumes from that record.
pub fn execute_watched<S: Source, D: Destination>(
    src: &mut S,
    mut dest: D,
    job: &Job,
    prep: Prepared<D::Dir>,
    watch: &mut dyn Watch,
) -> Report {
    let mut report = Report {
        warnings: prep.warnings,
        left: prep.left.clone(),
        ..Report::default()
    };
    report.files.extend(prep.kept.iter().cloned());
    if dest.read_only() {
        // Opened for restart validation only: nothing is written, not even a close.
        report
            .files
            .extend(prep.plan.iter().map(|p| planned_line(job, p)));
        report.stopped = Some(Stop::ReadOnly);
        return report;
    }
    if prep.damaged || dest.damaged() {
        // A read found damage: `sumi-fat` refuses every change, and a FAT that lies about one
        // chain may list used clusters as free. Nothing is written, not even a close.
        report
            .files
            .extend(prep.plan.iter().map(|p| planned_line(job, p)));
        report.stopped = Some(Stop::DestinationDamaged);
        return report;
    }
    // No disk access is otherwise needed for a closed resume. Review
    // and Run are separate operator decisions. Recheck the live device
    // before repeating any credit, even when every file was kept.
    if !prep.retire_prior
        && let Err(f) = dest.revalidate()
    {
        for file in &mut report.files {
            file.outcome = Outcome::Unconfirmed;
        }
        report
            .files
            .extend(prep.plan.iter().map(|p| planned_line(job, p)));
        report.stopped = Some(lost(f));
        return report;
    }
    // A fully checked, closed export needs no new record. In particular,
    // repeated checks of a full disk must not consume another generation.
    if !prep.retire_prior && prep.closed && prep.plan.is_empty() {
        report.record_generation = prep.record_generation().unwrap_or_default();
        if watch.should_stop() {
            report.stopped = Some(Stop::Cancelled);
        }
        if let Err(f) = dest.close() {
            report.stopped.get_or_insert(Stop::CloseFailed(f));
        }
        if report.stopped.is_none() && watch.should_stop() {
            report.stopped = Some(Stop::Cancelled);
        }
        return report;
    }
    let own = Own::new(&job.id);
    let folder = own.folder();
    let total = prep.plan.iter().filter(|p| p.refused.is_none());
    let progress = Progress {
        files_done: 0,
        files_total: total.clone().count(),
        bytes_done: 0,
        bytes_total: total
            .filter_map(|p| job.files.get(p.index))
            .map(|f| f.len)
            .fold(0u64, u64::saturating_add),
    };
    let mut x = Exec {
        src,
        dest: &mut dest,
        job,
        own,
        watch,
        progress,
        target: prep.target,
        jobdir: prep.jobdir,
        handles: BTreeMap::new(),
        dirs: prep.dirs,
        seq: prep.next_staging.max(1),
        reserve_to: prep.next_staging.max(1),
        limit: 1,
        folder_used: prep.records.len()
            + prep
                .left
                .iter()
                .filter(|l| l.dir.len() == 1 && l.dir.first() == Some(&folder))
                .count(),
        generation: prep.generation,
        // A recovery run removes only records it wrote itself. Keep
        // earlier generations in the folder occupancy count above.
        records: if prep.retire_prior {
            prep.records
        } else {
            Vec::new()
        },
        recovery: !prep.retire_prior,
        published_len: prep.kept_entries.iter().map(record::entry_len).sum(),
        published: prep.kept_entries,
        batch: Vec::new(),
        batch_len: 0,
        batch_bytes: 0,
        report,
    };
    let r = x.run(&prep.plan, &prep.leftovers);
    // A stop with the disk still writable: the batch staged and never recorded goes, so the
    // disk can be closed cleanly. Recovery never removes these on a later run.
    if r.is_err()
        && !matches!(r, Err(Stop::DestinationLost(_) | Stop::DestinationDamaged))
        && let Some(t) = x.jobdir
    {
        for s in core::mem::take(&mut x.batch) {
            if x.unstage(t, &s.entry).is_err() {
                break;
            }
        }
    }
    let mut report = x.report;
    if let Err(stop) = r {
        report.stopped = Some(stop);
    }
    let gone = matches!(
        report.stopped,
        Some(Stop::DestinationLost(_) | Stop::DestinationDamaged)
    );
    if !gone && let Err(f) = dest.close() {
        report.stopped.get_or_insert(Stop::CloseFailed(f));
    }
    if report.stopped.is_none() && watch.should_stop() {
        report.stopped = Some(Stop::Cancelled);
    }
    report
}

/// The files one batch takes (see [`Exec::next_limit`]): its staging files (two per file, the
/// reservation's slack) and `folder_used` other entries fit the job folder, four left for
/// records.
fn batch_limit(batch_files: usize, published: usize, folder_used: usize) -> usize {
    let room = FOLDER_SLOTS.saturating_sub(RESERVE_SLACK as usize + 4 + folder_used) / 2;
    batch_files.max(published / 4).min(room).max(1)
}

/// A planned file's line before it is attempted: refused, or not attempted yet.
fn planned_line(job: &Job, p: &Planned) -> FileReport {
    FileReport {
        source: job
            .files
            .get(p.index)
            .map(|f| f.path.clone())
            .unwrap_or_default(),
        dir: p.dir.clone(),
        name: p.name.clone(),
        name_changes: p.name_changes,
        renamed: p.renamed,
        outcome: match p.refused {
            Some(r) => Outcome::Refused(r),
            None => Outcome::NotAttempted,
        },
    }
}

impl<S: Source, D: Destination> Exec<'_, S, D> {
    fn run(&mut self, plan: &[Planned], leftovers: &[String]) -> Result<(), Stop> {
        // Every planned file gets its line now, as not attempted.
        let first = self.report.files.len();
        for p in plan {
            self.report.files.push(planned_line(self.job, p));
        }
        let target = self.make_target()?;
        let jd = self.make_jobdir(target)?;
        // Only the legacy planner supplies leftovers. Recovery skips
        // them, even if a record claims them in its reservation.
        for name in leftovers {
            soft(self.dest.remove(jd, name))?;
        }
        for (k, p) in plan.iter().enumerate() {
            if p.refused.is_some() {
                continue;
            }
            if self.watch.should_stop() {
                return self.cancel(jd);
            }
            if !self.batch.is_empty()
                && (self.low()
                    || self.batch.len() >= self.limit
                    || self.batch_bytes >= self.job.options.batch_bytes)
            {
                self.publish_batch(jd)?;
            }
            // A record reserving staging numbers comes before the first staging file (the run
            // starts with none reserved) and whenever they run low with nothing staged (spent
            // on files that failed, or on a batch that did not verify), so a cut leaves only
            // staging files a record identifies.
            if self.batch.is_empty() && self.low() {
                self.write_record(jd, RecordKind::Next)?;
            }
            // The previous batch and its reservation may have taken
            // several flushes. A disconnect during them must stop even
            // a zero-length or single-chunk file from starting.
            if self.watch.should_stop() {
                return self.cancel(jd);
            }
            let line = first + k;
            let base = self.progress.bytes_done;
            match self.stage(jd, p, line) {
                Ok(()) => {}
                Err(Fail::File(o)) => self.set(line, o),
                Err(Fail::Stop(Stop::Cancelled)) => return self.cancel(jd),
                Err(Fail::Stop(s)) => return Err(s),
            }
            let len = self.job.files.get(p.index).map_or(0, |f| f.len);
            self.progress.files_done += 1;
            self.progress.bytes_done = base.saturating_add(len);
            self.watch.progress(self.progress);
        }
        self.publish_batch(jd)?;
        if self.watch.should_stop() {
            return self.cancel(jd);
        }
        self.write_record(jd, RecordKind::Done)?;
        if self.watch.should_stop() {
            Err(Stop::Cancelled)
        } else {
            Ok(())
        }
    }

    /// Fewer staging numbers left in the reservation than a file may need.
    fn low(&self) -> bool {
        self.reserve_to.saturating_sub(self.seq) < LOW_NUMBERS
    }

    /// A stop asked for: what is staged is verified, recorded and published first, then a
    /// record names every published file and reserves nothing.
    fn cancel(&mut self, jd: D::Dir) -> Result<(), Stop> {
        self.publish_batch(jd)?;
        self.write_record(jd, RecordKind::Cancelled)?;
        Err(Stop::Cancelled)
    }

    /// The directory `name` in `parent`, made when it is missing (a file there is a bad
    /// target). Without room for it nothing can be recorded either.
    fn dir_in(&mut self, parent: D::Dir, name: &str) -> Result<D::Dir, Stop> {
        match self.dest.lookup(parent, name) {
            Ok(Some(e)) if e.is_dir => self.dest.open_dir(parent, name),
            Ok(Some(_)) => return Err(Stop::BadTarget),
            Ok(None) => self.dest.create_dir(parent, name, self.job.now_ns),
            Err(f) => Err(f),
        }
        .map_err(|f| match f {
            DestFault::NoSpace => Stop::NoSpaceForRecord,
            f if f.ends_writing() => lost(f),
            _ => Stop::BadTarget,
        })
    }

    /// The job folder in the target, made when it is missing (one 8.3 entry, so a cut leaves
    /// it whole or absent).
    fn make_jobdir(&mut self, target: D::Dir) -> Result<D::Dir, Stop> {
        if let Some(j) = self.jobdir {
            return Ok(j);
        }
        let name = self.own.folder();
        let d = self.dir_in(target, &name)?;
        self.jobdir = Some(d);
        Ok(d)
    }

    fn set(&mut self, line: usize, o: Outcome) {
        if let Some(f) = self.report.files.get_mut(line) {
            f.outcome = o;
        }
    }

    /// The target directory, made where it is missing.
    fn make_target(&mut self) -> Result<D::Dir, Stop> {
        if let Some(t) = self.target {
            self.handles.insert(Vec::new(), t);
            return Ok(t);
        }
        let mut d = self.dest.root();
        for c in &self.job.target {
            d = self.dir_in(d, c)?;
        }
        self.target = Some(d);
        self.handles.insert(Vec::new(), d);
        if let Some(root) = self.dirs.get_mut(&Vec::new()) {
            root.handle = Some(d);
        }
        Ok(d)
    }

    /// The final directory `path` below the target, made where it is missing.
    fn ensure_dir(&mut self, path: &[String]) -> Result<D::Dir, Fail> {
        for i in 0..path.len() {
            let pre = path.get(..=i).unwrap_or_default();
            if self.handles.contains_key(pre) {
                continue;
            }
            let parent = *path
                .get(..i)
                .and_then(|p| self.handles.get(p))
                .ok_or(Fail::Stop(Stop::BadTarget))?;
            let name = path.get(i).ok_or(Fail::Stop(Stop::BadTarget))?;
            let d = match self.dest.lookup(parent, name).map_err(dest_fail)? {
                Some(e) if e.is_dir => self.dest.open_dir(parent, name),
                Some(_) => Err(DestFault::Exists),
                None => self.dest.create_dir(parent, name, self.job.now_ns),
            }
            .map_err(dest_fail)?;
            self.handles.insert(pre.to_vec(), d);
        }
        self.handles
            .get(path)
            .copied()
            .ok_or(Fail::Stop(Stop::BadTarget))
    }

    /// A name for a new staging file in the job folder, from the reservation of the last
    /// record written.
    fn next_staging_name(&mut self, jd: D::Dir) -> Result<String, Fail> {
        loop {
            if self.seq >= self.reserve_to {
                return Err(Fail::Stop(Stop::StagingNumbersUsed));
            }
            let n = staging_name(self.seq);
            self.seq += 1;
            if self.dest.lookup(jd, &n).map_err(dest_fail)?.is_none() {
                return Ok(n);
            }
        }
    }

    /// The files the next batch takes: the job's batch size, growing with the job (a quarter
    /// of what is published), but never more than the job folder holds as staging files (two
    /// per file) beside its records and the files left in it.
    fn next_limit(&self) -> usize {
        batch_limit(
            self.job.options.batch_files,
            self.published.len(),
            self.folder_used,
        )
    }

    /// Whether `name` is free in final directory `path` (handle `dir`): neither planned nor
    /// on the disk.
    fn free(&mut self, path: &[String], dir: D::Dir, name: &str) -> Result<bool, Fail> {
        let fold = self.dest.fold(name);
        let planned = self
            .dirs
            .get(path)
            .is_some_and(|s| s.names.contains_key(&fold));
        let top = path.is_empty() && self.own.reserved(name);
        Ok(!planned && !top && self.dest.lookup(dir, name).map_err(dest_fail)?.is_none())
    }

    fn take(&mut self, path: &[String], name: &str) {
        let fold = self.dest.fold(name);
        self.dirs
            .entry(path.to_vec())
            .or_insert_with(|| DirPlan {
                handle: None,
                names: BTreeMap::new(),
                damaged: false,
            })
            .names
            .insert(fold, Kind::PlannedFile);
    }

    /// The planned name confirmed against the disk: it is free there unless something made it
    /// since the plan, in which case the next free numbered name (or a refusal when the job
    /// skips collisions).
    fn confirm(&mut self, p: &Planned, dir: D::Dir) -> Result<(String, bool), Fail> {
        if self.dest.lookup(dir, &p.name).map_err(dest_fail)?.is_none() {
            return Ok((p.name.clone(), false));
        }
        if self.job.options.collisions == Collisions::Skip {
            return Err(Fail::File(Outcome::Refused(Refusal::Collision)));
        }
        let max = Limit::of(&self.dest.fidelity());
        for n in 2..=99_999u32 {
            let Some(c) = numbered(&*self.dest, &p.name, n, max) else {
                continue;
            };
            if self.free(&p.dir, dir, &c)? {
                self.take(&p.dir, &c);
                return Ok((c, true));
            }
        }
        Err(Fail::File(Outcome::Refused(Refusal::NoFreeName)))
    }

    /// `<base>.partial` and `<base>.damage.txt`, both free, from the file's final name.
    fn pair_names(&mut self, p: &Planned, dir: D::Dir) -> Result<(String, String), Fail> {
        let max = Limit::of(&self.dest.fidelity());
        let base = pair_base(&p.name, max);
        for n in 1..=99_999u32 {
            let b = if n == 1 {
                Some(base.clone())
            } else {
                numbered(&*self.dest, &base, n, max.less(DAMAGE_SUFFIX))
            };
            let Some(b) = b else { continue };
            let partial = alloc::format!("{b}{PARTIAL_SUFFIX}");
            let report = alloc::format!("{b}{DAMAGE_SUFFIX}");
            if !self.dest.valid(&partial) || !self.dest.valid(&report) {
                continue;
            }
            if self.free(&p.dir, dir, &partial)? && self.free(&p.dir, dir, &report)? {
                self.take(&p.dir, &partial);
                self.take(&p.dir, &report);
                return Ok((partial, report));
            }
        }
        Err(Fail::File(Outcome::Refused(Refusal::NoFreeName)))
    }

    /// Whether a staging file of `len` bytes leaves room for the next two records, each naming
    /// at most every file published, the batch staged so far, and the file being staged (at
    /// most `entry_bound` bytes): `NoSpace` for this file if not, so a file that does not fit is
    /// refused whole before it is written, and the record naming the batch always has its room
    /// (K-E2). The destination's free space must be what file data can still take
    /// ([`Destination::free_bytes`]).
    fn leaves_record_room(&self, len: u64, entry_bound: u64) -> Result<(), Fail> {
        // The running total is the batch's: checked in debug builds, on small batches only
        // (summing every time is what the total saves).
        debug_assert!(
            self.batch.len() > 64
                || self.batch_len
                    == self
                        .batch
                        .iter()
                        .map(|s| record::entry_len(&s.entry))
                        .sum::<u64>()
        );
        let rec = record::RECORD_HEAD
            .saturating_add(self.published_len)
            .saturating_add(self.batch_len)
            .saturating_add(entry_bound);
        // Stop before opening a file if even one more worst-case
        // entry could cause the next generation to exceed our reader.
        if self.recovery && rec > record::RECOVERY_BYTES {
            return Err(Fail::Stop(Stop::RecordTooLarge));
        }
        // Two records' room: the batch's, and the one after it (the next batch's or the
        // closing one), written before the batch's is removed (on Kura its blocks then stay
        // pending a while).
        let need = self
            .dest
            .bytes_for(len)
            .saturating_add(self.dest.bytes_for(rec).saturating_mul(2));
        if need > self.dest.free_bytes() {
            return Err(Fail::File(Outcome::NoSpace));
        }
        Ok(())
    }

    /// Drops a writer after a failure, keeping the failure that matters.
    fn drop_writer(&mut self, w: D::Writer, why: Fail) -> Fail {
        match self.dest.abort(w) {
            Err(f) if f.ends_writing() => Fail::Stop(lost(f)),
            _ => why,
        }
    }

    /// Streams one file into a staging file and queues it for its batch.
    fn stage(&mut self, jd: D::Dir, p: &Planned, line: usize) -> Result<(), Fail> {
        let job = self.job;
        let sel = job.files.get(p.index).ok_or(Fail::Stop(Stop::BadTarget))?;
        let dir = self.ensure_dir(&p.dir)?;
        self.dest.check_fits(sel.len).map_err(dest_fail)?;
        let entry_bound = record::entry_bound(&sel.path, &p.dir);
        self.leaves_record_room(sel.len, entry_bound)?;
        let staging = self.next_staging_name(jd)?;
        // The source's owner and mode go with the copy (a destination that keeps them, Kura,
        // gives them; FAT keeps none), less the set-id bits until the copy is published whole.
        let owner = FileOwner {
            uid: sel.uid,
            gid: sel.gid,
            mode: sel.mode & 0o7777 & !SET_ID,
        };
        let new = NewFile {
            mtime_ns: sel.mtime_ns,
            owner: Some(owner),
        };
        if self.watch.should_stop() {
            return Err(Fail::Stop(Stop::Cancelled));
        }
        let mut w = self.dest.create(jd, &staging, new).map_err(dest_fail)?;
        let mut h = record::hasher();
        let mut damage = Damage::default();
        let chunk = job.options.chunk.max(1);
        let mut buf = scratch(chunk.min(usize::try_from(sel.len).unwrap_or(chunk)));
        let mut off = 0u64;
        let mut writing = true;
        while off < sel.len {
            if off > 0 && self.watch.should_stop() {
                return Err(self.drop_writer(w, Fail::Stop(Stop::Cancelled)));
            }
            let n = usize::try_from(sel.len - off).unwrap_or(chunk).min(chunk);
            let Some(b) = buf.get_mut(..n) else {
                return Err(self.drop_writer(w, Fail::Stop(Stop::BadTarget)));
            };
            let s = match self.src.read(sel.file, off, b) {
                Ok(s) => s,
                Err(f) => return Err(self.drop_writer(w, src_fail(f))),
            };
            if s.len != n {
                return Err(self.drop_writer(w, src_fail(SourceFault::Changed)));
            }
            if let Err(f) = damage.add(&s, self.recovery) {
                return Err(self.drop_writer(w, src_fail(f)));
            }
            if damage.damaged() && !job.options.best_effort {
                // Left out: read on only to report the whole damage truthfully.
                writing = false;
            }
            if writing {
                if let Err(f) = self.dest.write(&mut w, b) {
                    return Err(self.drop_writer(w, dest_fail(f)));
                }
                h.update(b);
            }
            off += n as u64;
            self.progress.bytes_done = self.progress.bytes_done.saturating_add(n as u64);
            self.watch.progress(self.progress);
        }
        if !writing {
            let why = Fail::File(Outcome::Damaged(damage.summary(sel.len)));
            return Err(self.drop_writer(w, why));
        }
        let (final_name, partial) = if damage.damaged() {
            match self.pair_names(p, dir) {
                Ok(names) => (None, Some(names)),
                Err(e) => return Err(self.drop_writer(w, e)),
            }
        } else {
            match self.confirm(p, dir) {
                Ok(n) => (Some(n), None),
                Err(e) => return Err(self.drop_writer(w, e)),
            }
        };
        self.dest.finish(w).map_err(dest_fail)?;
        let hash = *h.finalize().as_bytes();
        let mut keep_mode = None;
        let mut entry = record::Entry {
            source: sel.path.clone(),
            dir: p.dir.clone(),
            state: State::Staged,
            name_changes: p.name_changes,
            renamed: p.renamed,
            file: Artifact {
                name: String::new(),
                staging: staging.clone(),
                len: sel.len,
                hash,
            },
            report: None,
        };
        match (final_name, partial) {
            (Some((name, renamed)), _) => {
                if self.dest.fidelity().mode && sel.mode & SET_ID != 0 {
                    keep_mode = Some(sel.mode & 0o7777);
                }
                entry.file.name = name.clone();
                entry.renamed |= renamed;
                if let Some(f) = self.report.files.get_mut(line) {
                    f.name = name;
                    f.renamed |= renamed;
                }
            }
            (None, Some((partial, report))) => {
                entry.file.name = partial.clone();
                let text = damage.text(&show_path(&sel.path), &partial, sel.len);
                // The report names the file and its damage: it is the file's owner's, with
                // the file's permission bits less execute, set-id and sticky.
                let report_owner = FileOwner {
                    mode: owner.mode & 0o666,
                    ..owner
                };
                match self.stage_text(jd, text.as_bytes(), report_owner, entry_bound) {
                    Ok((rs, rhash)) => {
                        entry.report = Some((
                            Artifact {
                                name: report,
                                staging: rs,
                                len: text.len() as u64,
                                hash: rhash,
                            },
                            damage.summary(sel.len),
                        ));
                    }
                    Err(e) => {
                        soft(self.dest.remove(jd, &staging))?;
                        return Err(e);
                    }
                }
            }
            (None, None) => return Err(Fail::Stop(Stop::BadTarget)),
        }
        self.batch_bytes = self.batch_bytes.saturating_add(sel.len);
        self.batch_len = self.batch_len.saturating_add(record::entry_len(&entry));
        self.batch.push(Staged {
            index: p.index,
            line,
            dir,
            entry,
            keep_mode,
        });
        Ok(())
    }

    /// Stages `data` (a damage report, owned as `owner` where the destination keeps owners)
    /// and answers its staging name and digest.
    fn stage_text(
        &mut self,
        jd: D::Dir,
        data: &[u8],
        owner: FileOwner,
        entry_bound: u64,
    ) -> Result<(String, [u8; 32]), Fail> {
        self.dest.check_fits(data.len() as u64).map_err(dest_fail)?;
        self.leaves_record_room(data.len() as u64, entry_bound)?;
        let name = self.next_staging_name(jd)?;
        let new = NewFile {
            mtime_ns: self.job.now_ns,
            owner: Some(owner),
        };
        let mut w = self.dest.create(jd, &name, new).map_err(dest_fail)?;
        if let Err(f) = self.dest.write(&mut w, data) {
            return Err(self.drop_writer(w, dest_fail(f)));
        }
        self.dest.finish(w).map_err(dest_fail)?;
        let mut h = record::hasher();
        h.update(data);
        Ok((name, *h.finalize().as_bytes()))
    }

    /// Removes a staged file's staging names (best effort but for a lost disk).
    fn unstage(&mut self, jd: D::Dir, e: &record::Entry) -> Result<(), Stop> {
        soft(self.dest.remove(jd, &e.file.staging))?;
        if let Some((r, _)) = &e.report {
            soft(self.dest.remove(jd, &r.staging))?;
        }
        Ok(())
    }

    /// Verifies, records and publishes the batch (see [`execute`]).
    fn publish_batch(&mut self, jd: D::Dir) -> Result<(), Stop> {
        if self.batch.is_empty() {
            return Ok(());
        }
        self.dest.flush().map_err(lost)?;
        let batch = core::mem::take(&mut self.batch);
        self.batch_bytes = 0;
        self.batch_len = 0;
        let mut good = Vec::new();
        for s in batch {
            let e = &s.entry;
            let mut ok = staged_ok(self.dest, jd, &e.file.staging, e.file.len, &e.file.hash)?;
            if let Some((r, _)) = &e.report {
                ok = ok && staged_ok(self.dest, jd, &r.staging, r.len, &r.hash)?;
            }
            if ok {
                good.push(s);
            } else {
                self.unstage(jd, &s.entry)?;
                self.set(s.line, Outcome::VerifyFailed);
            }
        }
        if good.is_empty() {
            return Ok(());
        }
        // The record names the batch before any of it is renamed.
        self.batch = good;
        if let Err(stop) = self.write_record(jd, RecordKind::Next) {
            if stop == Stop::NoSpaceForRecord {
                for s in core::mem::take(&mut self.batch) {
                    self.unstage(jd, &s.entry)?;
                    self.set(s.line, Outcome::NoSpace);
                }
            }
            return Err(stop);
        }
        let good = core::mem::take(&mut self.batch);
        let mut renamed: Vec<Staged<D::Dir>> = Vec::new();
        for s in good {
            match self.rename(jd, &s) {
                Ok(()) => renamed.push(s),
                Err(Fail::File(o)) => self.set(s.line, o),
                Err(Fail::Stop(stop)) => {
                    for r in &renamed {
                        self.set(r.line, Outcome::Unconfirmed);
                    }
                    return Err(stop);
                }
            }
        }
        if let Err(f) = self.dest.flush() {
            for r in &renamed {
                self.set(r.line, Outcome::Unconfirmed);
            }
            return Err(lost(f));
        }
        // A successful flush does not verify the rename. Open the final
        // names through the same exclusive session (including both files
        // of a partial pair). If this read fails, stop before another
        // write and leave the batch's durable record for the next run.
        for s in &renamed {
            self.set(s.line, Outcome::Unconfirmed);
        }
        for mut s in renamed {
            let file = self.job.files.get(s.index).ok_or(Stop::BadTarget)?;
            let e = &s.entry;
            let artifacts = core::iter::once(&e.file).chain(e.report.as_ref().map(|(r, _)| r));
            for a in artifacts {
                if !staged_ok(self.dest, s.dir, &a.name, a.len, &a.hash)? {
                    return Err(Stop::DestinationDamaged);
                }
            }
            if !super::resume::attributes(self.dest, s.dir, file, e)? {
                return Err(Stop::DestinationDamaged);
            }
            let o = match &s.entry.report {
                None => Outcome::Exported,
                Some((r, d)) => Outcome::Partial {
                    partial: s.entry.file.name.clone(),
                    report: r.name.clone(),
                    damage: *d,
                },
            };
            self.set(s.line, o);
            s.entry.state = State::Published;
            self.published_len = self
                .published_len
                .saturating_add(record::entry_len(&s.entry));
            self.published.push(s.entry);
        }
        Ok(())
    }

    /// Moves a staged file (a partial pair's report first) to its final names; a complete
    /// file is published with the set-id bits its staging copy was made without, in one step
    /// ([`Destination::publish`]). A failure that does not stop the job removes what was
    /// moved and what is left staged.
    fn rename(&mut self, jd: D::Dir, s: &Staged<D::Dir>) -> Result<(), Fail> {
        let e = &s.entry;
        if let Some((r, _)) = &e.report
            && let Err(f) = self.dest.rename(jd, &r.staging, s.dir, &r.name)
        {
            let fail = dest_fail(f);
            if let Fail::File(_) = fail {
                self.unstage(jd, e)?;
            }
            return Err(fail);
        }
        let to = &e.file.name;
        if let Err(f) = self
            .dest
            .publish(jd, &e.file.staging, s.dir, to, s.keep_mode)
        {
            let fail = dest_fail(f);
            if let Fail::File(_) = fail {
                if let Some((r, _)) = &e.report {
                    soft(self.dest.remove(s.dir, &r.name))?;
                }
                soft(self.dest.remove(jd, &e.file.staging))?;
            }
            return Err(fail);
        }
        Ok(())
    }

    /// Writes the next record generation: every published file, and the batch as staged; read
    /// back and checked; flushed; then the older records removed.
    fn write_record(&mut self, jd: D::Dir, kind: RecordKind) -> Result<(), Stop> {
        let mut entries = self.published.clone();
        entries.extend(self.batch.iter().map(|s| s.entry.clone()));
        let closed = kind == RecordKind::Done;
        // The next batch's staging numbers (none after the last record, or a cancel's).
        let (limit, reserve) = if kind != RecordKind::Next {
            (self.limit, (self.seq, self.seq))
        } else {
            let limit = self.next_limit();
            let to = self.seq + 2 * limit as u64 + RESERVE_SLACK;
            if to > MAX_NUMBER + 1 {
                return Err(Stop::StagingNumbersUsed);
            }
            (limit, (self.seq, to))
        };
        let mut generation = self.generation + 1;
        let mut name = record_name(generation);
        while soft(self.dest.lookup(jd, &name))?.flatten().is_some() {
            generation += 1;
            name = record_name(generation);
        }
        if generation > MAX_NUMBER {
            return Err(Stop::NoSpaceForRecord);
        }
        let rec = Record {
            job: self.job.id,
            source: self.job.source,
            generation,
            closed,
            reserve,
            entries,
        };
        if self.recovery && !rec.fits_recovery() {
            return Err(Stop::RecordTooLarge);
        }
        let bytes = rec.encode();
        if bytes.len() as u64 > MAX_RECORD {
            return Err(Stop::RecordTooLarge);
        }
        // Only a loss or damage leaves the disk unclosed; a name taken or a full folder is the
        // record's own failure, and the disk is still closed cleanly.
        let stop = |f: DestFault| match f {
            DestFault::NoSpace | DestFault::TooLarge => Stop::NoSpaceForRecord,
            f if f.ends_writing() => lost(f),
            f => Stop::RecordNotWritten(f),
        };
        self.dest.check_fits(bytes.len() as u64).map_err(stop)?;
        // The engine's own file: no source owner (a Kura destination gives it the account it
        // was opened for).
        let new = NewFile {
            mtime_ns: self.job.now_ns,
            owner: None,
        };
        let mut w = self.dest.create(jd, &name, new).map_err(stop)?;
        for c in bytes.chunks(self.job.options.chunk.max(1)) {
            if let Err(f) = self.dest.write(&mut w, c) {
                let _ = self.dest.abort(w);
                return Err(stop(f));
            }
        }
        self.dest.finish(w).map_err(stop)?;
        self.dest.flush().map_err(lost)?;
        let mut back = Vec::new();
        self.dest
            .read_file(jd, &name, &mut |b| back.extend_from_slice(b))
            .map_err(|f| match f {
                f if f.ends_writing() => lost(f),
                f => Stop::RecordNotWritten(f),
            })?;
        if Record::decode(&back, generation).as_ref() != Some(&rec) {
            // Written by this run a moment ago: removing it is safe, and an older record
            // stays the newest.
            soft(self.dest.remove(jd, &name))?;
            return Err(Stop::RecordUnverified);
        }
        // Only this run's records for a verified recovery plan.
        for old in core::mem::take(&mut self.records) {
            soft(self.dest.remove(jd, &old))?;
        }
        self.records.push(name);
        self.generation = generation;
        self.limit = limit;
        self.reserve_to = reserve.1;
        self.report.record_generation = generation;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_batch_never_outgrows_the_job_folder() {
        assert_eq!(batch_limit(64, 0, 0), 64);
        assert_eq!(batch_limit(64, 1000, 0), 250);
        let most = batch_limit(usize::MAX, 0, 0);
        assert!(
            2 * most + RESERVE_SLACK as usize + 4 <= FOLDER_SLOTS,
            "{most}"
        );
        assert_eq!(most, batch_limit(1, 10_000_000, 0));
        let crowded = batch_limit(usize::MAX, 0, 60_000);
        assert!(2 * crowded + RESERVE_SLACK as usize + 4 + 60_000 <= FOLDER_SLOTS);
        assert_eq!(batch_limit(64, 0, FOLDER_SLOTS), 1);
    }
}
