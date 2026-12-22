//! [`prepare_verified`] and [`prepare`]: restart validation and the plan, reading only.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use super::dest::{DestEntry, DestFault, Destination};
use super::names::{Own, numbered, record_generation, record_name, staging_number};
use super::record::{self, MAX_RECORD, Record};
use super::{
    Collisions, FileReport, Job, Left, LeftReason, Outcome, Refusal, Source, State, Stop, Warnings,
    resume,
};

/// One file of the job as planned: where it goes, or why it is refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Planned {
    /// The file's index in [`Job::files`].
    pub index: usize,
    /// Its final directory below the target.
    pub dir: Vec<String>,
    /// Its final name (empty when refused).
    pub name: String,
    /// What the mapping changed (`sumi_fat::name::change` bits), here and above.
    pub name_changes: u8,
    /// It, or a directory above it, got a numbered name.
    pub renamed: bool,
    pub refused: Option<Refusal>,
}

/// The service may see one destination name for a complete file or
/// two for a partial pair. Leave room for both the target and the
/// staging folder. The independent byte budget includes aliases and
/// repeated path prefixes. These are work limits, not allocator sizes.
const DIRECTORY_ENTRIES: usize = 16_384;

/// Destination work left in a bounded recovery request.
pub(crate) struct Budget {
    entries: usize,
    bytes: usize,
}

impl Budget {
    fn new() -> Self {
        Self {
            entries: 32_768,
            bytes: 2 << 20,
        }
    }

    fn name(&mut self, n: &str) -> Result<(), DestFault> {
        // A String header and room for spare capacity in a path,
        // plus the bytes of this component.
        let charge = n.len().saturating_add(2 * core::mem::size_of::<String>());
        self.bytes = self
            .bytes
            .checked_sub(charge)
            .ok_or(DestFault::DirectoryLimit)?;
        Ok(())
    }

    fn path(&mut self, path: &[String]) -> Result<(), Stop> {
        for component in path {
            self.name(component).map_err(lost)?;
        }
        Ok(())
    }
}

/// What [`prepare`] found and planned; [`super::execute`] carries it out.
pub struct Prepared<Dir> {
    pub(crate) budget: Option<Budget>,
    /// The files to export, in job order (refused ones included, never written).
    pub plan: Vec<Planned>,
    /// Files an earlier run of this job published, validated again now: they are not
    /// exported again.
    pub kept: Vec<FileReport>,
    /// Files an earlier record named that did not validate (cut while being renamed, or
    /// changed since): planned again if the job still selects them.
    pub lost: Vec<FileReport>,
    pub warnings: Warnings,
    /// The bytes the planned files take on the destination, and the free bytes now.
    pub bytes: u64,
    pub free: u64,
    pub(crate) target: Option<Dir>,
    /// The job folder in the target (module docs of [`super`]), when it exists.
    pub(crate) jobdir: Option<Dir>,
    pub(crate) kept_entries: Vec<record::Entry>,
    /// Whether the record read was the job's last (closed) one; false with no record.
    pub(crate) closed: bool,
    /// The generation of the record read, if one was.
    pub(crate) record_read: Option<u64>,
    /// The newest record generation on the disk (any of this job's record names).
    pub(crate) generation: u64,
    /// The job folder's matching records. Only the legacy planner
    /// permits removing these once a newer one is durable.
    pub(crate) records: Vec<String>,
    /// False for the recovery service. An unsigned record can help
    /// identify a copy, but cannot authorize any deletion on restart.
    pub(crate) retire_prior: bool,
    /// Staging files identified for cleanup by the legacy planner.
    /// Always empty for recovery.
    pub(crate) leftovers: Vec<String>,
    /// The first staging number the next reservation may use: past every staging number on
    /// the disk or in the record.
    pub(crate) next_staging: u64,
    /// Files the job leaves where they are and reports: never removed, since the job cannot
    /// prove it made them, and their names stay taken.
    pub left: Vec<Left>,
    /// A read found damage on the disk ([`Destination::damaged`]): [`super::execute`] writes
    /// nothing ([`Stop::DestinationDamaged`]). The validation and the plan are still whole.
    pub damaged: bool,
    pub(crate) dirs: BTreeMap<Vec<String>, DirPlan<Dir>>,
}

impl<Dir> Prepared<Dir> {
    /// The matching record read, if any. A read-only check can thus
    /// distinguish an empty export from no earlier record at all.
    pub fn record_generation(&self) -> Option<u64> {
        self.record_read
    }

    /// Nothing found and nothing planned yet.
    fn empty(target: Option<Dir>, free: u64) -> Self {
        Prepared {
            budget: None,
            plan: Vec::new(),
            kept: Vec::new(),
            lost: Vec::new(),
            warnings: Warnings::default(),
            bytes: 0,
            free,
            target,
            jobdir: None,
            kept_entries: Vec::new(),
            closed: false,
            record_read: None,
            generation: 0,
            records: Vec::new(),
            retire_prior: true,
            leftovers: Vec::new(),
            next_staging: 0,
            left: Vec::new(),
            damaged: false,
            dirs: BTreeMap::new(),
        }
    }
}

/// What a final directory holds and what the plan put in it.
pub(crate) struct DirPlan<Dir> {
    /// The directory on the disk, when it exists now.
    pub(crate) handle: Option<Dir>,
    pub(crate) names: BTreeMap<String, Kind>,
    /// It exists on the disk and does not read: nothing is planned into it.
    pub(crate) damaged: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// Recovery merges directories only under their actual spelling.
    /// A FAT short alias can already refer to another selected parent.
    ExistingDir(Option<String>),
    ExistingFile,
    /// The directory the plan gave this source directory; `true` when it exists on the disk
    /// (the plan merges into it).
    PlannedDir(Vec<Vec<u8>>, bool),
    PlannedFile,
}

/// The stop for a fault where the job cannot go on without the answer.
pub(crate) fn lost(f: DestFault) -> Stop {
    match f {
        DestFault::Damaged => Stop::DestinationDamaged,
        DestFault::DirectoryLimit => Stop::DestinationTooLarge,
        f => Stop::DestinationLost(f),
    }
}

/// Fails the whole call only for a fault that stops the job; a damaged entry
/// ([`DestFault::Damaged`]) is an answer of `None` like any other entry's fault.
pub(crate) fn soft<T>(r: Result<T, DestFault>) -> Result<Option<T>, Stop> {
    match r {
        Ok(v) => Ok(Some(v)),
        Err(f) if f.stops_job() => Err(lost(f)),
        Err(_) => Ok(None),
    }
}

/// Reads only. Finds the target directory; reads this job's newest valid completion record
/// there and validates every file it names against the disk (name, length and content
/// digest read back through the same volume); then plans every other selected file: final
/// directories and names (mapped to valid names, collision-free renames or refusals), files
/// over the destination's largest file refused, and the warnings.
///
/// Damage below the target is an entry's answer ([`Left`],
/// [`Refusal::DamagedDirectory`]); but a target path, target listing or job folder that does
/// not read leaves nothing to validate or plan against, and is [`Stop::DestinationDamaged`].
///
/// This checks destination consistency only. For recovery use [`prepare_verified`].
pub fn prepare<D: Destination>(dest: &mut D, job: &Job) -> Result<Prepared<D::Dir>, Stop> {
    prepare_inner(dest, job, None, None)
}

/// Destination-only review for the legacy Plan request. Apply the same
/// memory bounds as recovery. This review must never authorize a run.
pub fn prepare_review<D: Destination>(dest: &mut D, job: &Job) -> Result<Prepared<D::Dir>, Stop> {
    prepare_bounded(dest, job, None)
}

/// Plan a recovery export, or check a dirty destination read-only (D06,
/// D07). First bind [`Job::id`] with [`super::resume_id`] on the current
/// pinned source. Reopen each earlier copy and compare the selected
/// object's current bytes, damage map and representable attributes.
/// A lost source ends planning. A changed or unverifiable file gets no
/// credit and stays in place. No file on either device is changed here.
///
/// The returned plan may be run only with that same job and pinned view,
/// after the required consents. A check-only session must drop it.
pub fn prepare_verified<D: Destination>(
    dest: &mut D,
    job: &Job,
    source: &mut dyn Source,
) -> Result<Prepared<D::Dir>, Stop> {
    prepare_bounded(dest, job, Some(source))
}

fn prepare_bounded<D: Destination>(
    dest: &mut D,
    job: &Job,
    source: Option<&mut dyn Source>,
) -> Result<Prepared<D::Dir>, Stop> {
    // FAT also builds a directory index for lookups. Install the
    // bound before following the first target component. Restore the
    // format's ordinary limits on both success and refusal.
    dest.limit_directory_entries(Some(DIRECTORY_ENTRIES));
    let result = prepare_inner(dest, job, source, Some(Budget::new()));
    dest.limit_directory_entries(None);
    result
}

fn prepare_inner<D: Destination>(
    dest: &mut D,
    job: &Job,
    source: Option<&mut dyn Source>,
    budget: Option<Budget>,
) -> Result<Prepared<D::Dir>, Stop> {
    let own = Own::new(&job.id);
    let fid = dest.fidelity();
    let cur = find_target(dest, job, budget.is_some())?;
    let mut p = Prepared::empty(cur, dest.free_bytes());
    p.budget = budget;
    if let Some(b) = &mut p.budget {
        b.path(&job.target)?;
    }
    p.retire_prior = source.is_none();
    let mut root = DirPlan {
        handle: cur,
        names: BTreeMap::new(),
        damaged: false,
    };
    if let Some(t) = cur {
        root.names = listed_names(dest, t, &mut p.budget).map_err(lost)?;
        let (rec, tmps) = read_job_folder(dest, job, &own, t, &mut p)?;
        // The disk can manufacture a valid-looking reservation. Only
        // the legacy planner treats it as proof of staging ownership.
        let reservation = rec.as_ref().filter(|_| p.retire_prior);
        sort_staging(&own, reservation, tmps, &mut p);
        if let Some(r) = rec {
            let maybe = validate_record(dest, t, r, &mut p, job, source)?;
            leave_maybe_copies(maybe, &mut p);
        }
    }
    p.dirs.insert(Vec::new(), root);
    plan_files(dest, job, &own, &mut p)?;
    for pl in p.plan.iter().filter(|pl| pl.refused.is_none()) {
        let Some(f) = job.files.get(pl.index) else {
            continue;
        };
        p.bytes = p.bytes.saturating_add(dest.bytes_for(f.len));
        p.warnings.private_files += u64::from(f.private);
        p.warnings.other_owners += u64::from(f.uid != job.account);
    }
    p.warnings.unprotected = !fid.owner || !fid.mode;
    p.warnings.coarse_times = fid.time_step_ns > 1 || fid.local_time;
    p.damaged = dest.damaged();
    Ok(p)
}

/// The target directory, as far as it exists (`None`: a component is missing).
fn find_target<D: Destination>(
    dest: &mut D,
    job: &Job,
    exact: bool,
) -> Result<Option<D::Dir>, Stop> {
    let mut cur = Some(dest.root());
    for c in &job.target {
        if !dest.valid(c) {
            return Err(Stop::BadTarget);
        }
        let Some(d) = cur else { continue };
        cur = match dest.lookup(d, c).map_err(lost)? {
            Some(e) if e.is_dir && (!exact || e.name == *c) => {
                Some(dest.open_dir(d, c).map_err(lost)?)
            }
            Some(_) => return Err(Stop::BadTarget),
            None => None,
        };
    }
    Ok(cur)
}

/// Charge every listing, even a second pass for possible short-name
/// copies. Neither duplicate names nor many small directories can
/// evade the cumulative budget. No partial listing reaches the plan.
fn listing<D: Destination>(
    dest: &mut D,
    d: D::Dir,
    budget: &mut Option<Budget>,
) -> Result<Vec<DestEntry>, DestFault> {
    let entries = dest.list(d)?;
    if let Some(b) = budget {
        b.entries = b
            .entries
            .checked_sub(entries.len())
            .ok_or(DestFault::DirectoryLimit)?;
        for e in &entries {
            b.name(&e.name)?;
            if let Some(alias) = &e.alias {
                b.name(alias)?;
            }
        }
    }
    Ok(entries)
}

/// The folded names (and aliases) a directory holds, as the planner sees them taken.
fn listed_names<D: Destination>(
    dest: &mut D,
    d: D::Dir,
    budget: &mut Option<Budget>,
) -> Result<BTreeMap<String, Kind>, DestFault> {
    let mut names = BTreeMap::new();
    for e in listing(dest, d, budget)? {
        let k = if e.is_dir {
            Kind::ExistingDir(budget.is_some().then(|| e.name.clone()))
        } else {
            Kind::ExistingFile
        };
        for n in core::iter::once(&e.name).chain(e.alias.as_ref()) {
            names.insert(dest.fold(n), k.clone());
        }
    }
    Ok(names)
}

/// A staging file found in the job folder: its number and name.
type Staging = (u64, String);

/// The job folder: every record in it read (one of another job, or of this job from another
/// source, stops the job; one that does not decode is left and reported), and its staging
/// files. Returns the newest valid record and the staging files found.
fn read_job_folder<D: Destination>(
    dest: &mut D,
    job: &Job,
    own: &Own,
    t: D::Dir,
    p: &mut Prepared<D::Dir>,
) -> Result<(Option<Record>, Vec<Staging>), Stop> {
    let folder = own.folder();
    let jd = match dest.lookup(t, &folder).map_err(lost)? {
        Some(e) if e.is_dir && (p.budget.is_none() || e.name == folder) => {
            Some(dest.open_dir(t, &folder).map_err(lost)?)
        }
        Some(_) => return Err(Stop::BadTarget),
        None => None,
    };
    p.jobdir = jd;
    let mut rec: Option<Record> = None;
    let mut tmps: Vec<Staging> = Vec::new();
    let Some(jd) = jd else {
        return Ok((rec, tmps));
    };
    let mut found: Vec<(u64, String, u64)> = Vec::new();
    for e in listing(dest, jd, &mut p.budget).map_err(lost)? {
        if e.is_dir {
            continue;
        }
        if let Some(n) = staging_number(&e.name) {
            p.next_staging = p.next_staging.max(n + 1);
            tmps.push((n, e.name.clone()));
        } else if let Some(g) = record_generation(&e.name) {
            p.generation = p.generation.max(g);
            found.push((g, e.name.clone(), e.len));
        }
    }
    // Recovery accepts only the writer's exact generation names. On
    // Kura, different spellings could otherwise claim one generation.
    for (g, name, len) in found {
        // The size in a listing can be stale. Also enforce it on the
        // stream and reject short, oversized or noncanonical records.
        let bounded = p.budget.is_some();
        let limit = if bounded {
            record::RECOVERY_BYTES
        } else {
            MAX_RECORD
        };
        let mut bytes = Vec::new();
        let mut excess = false;
        let read = if len > limit || (bounded && name != record_name(g)) {
            None
        } else {
            let r = dest.read_file(jd, &name, &mut |b| {
                if bytes.len().saturating_add(b.len()) as u64 > len {
                    excess = true;
                } else if !excess {
                    bytes.extend_from_slice(b);
                }
            });
            soft(r)?
        };
        let decoded = read.and_then(|_| {
            if excess || bytes.len() as u64 != len {
                None
            } else if bounded {
                Record::decode_recovery(&bytes, g)
            } else {
                Record::decode(&bytes, g)
            }
        });
        let Some(r) = decoded.filter(|r| {
            p.retire_prior || (name == record_name(g) && r.job == job.id && r.source == job.source)
        }) else {
            p.left.push(Left {
                dir: vec![folder.clone()],
                name,
                why: LeftReason::UnreadableRecord,
            });
            continue;
        };
        if r.job != job.id {
            // Another job whose id starts with the same four bytes.
            return Err(Stop::FolderOfAnotherJob);
        }
        if r.source != job.source {
            return Err(Stop::RecordForOtherSource);
        }
        p.records.push(name);
        if rec.as_ref().is_none_or(|n| r.generation > n.generation) {
            rec = Some(r);
        }
    }
    Ok((rec, tmps))
}

/// Only the legacy planner supplies a record to identify staging files
/// for cleanup. Verified recovery passes `None` and reports all previous
/// staging files without treating a record as authority to delete them.
fn sort_staging<Dir>(own: &Own, rec: Option<&Record>, tmps: Vec<Staging>, p: &mut Prepared<Dir>) {
    let mut mine: BTreeSet<u64> = BTreeSet::new();
    if let Some(r) = rec {
        p.next_staging = p.next_staging.max(r.reserve.1);
        for e in &r.entries {
            for a in core::iter::once(&e.file).chain(e.report.as_ref().map(|(a, _)| a)) {
                if let Some(n) = staging_number(&a.staging) {
                    p.next_staging = p.next_staging.max(n + 1);
                    if e.state == State::Staged {
                        mine.insert(n);
                    }
                }
            }
        }
    }
    for (n, name) in tmps {
        let reserved = rec.is_some_and(|r| (r.reserve.0..r.reserve.1).contains(&n));
        if reserved || mine.contains(&n) {
            p.leftovers.push(name);
        } else {
            p.left.push(Left {
                dir: vec![own.folder()],
                name,
                why: LeftReason::UnrecordedStaging,
            });
        }
    }
}

/// A file under a short name alone, in its directory, that may be a lost artifact's copy.
type MaybeCopy = (Vec<String>, String, String);

/// Every file the record names, validated against the disk: kept, or lost (with half of a
/// partial pair left where it is). Returns the short-name files that may be lost copies.
fn validate_record<D: Destination>(
    dest: &mut D,
    t: D::Dir,
    r: Record,
    p: &mut Prepared<D::Dir>,
    job: &Job,
    mut source: Option<&mut dyn Source>,
) -> Result<Vec<MaybeCopy>, Stop> {
    let mut maybe = Vec::new();
    // Both service paths must reject foreign entries before expanding
    // directory prefixes. A destination can submit a much deeper path
    // than a bounded source walk could ever have selected.
    let selected = if p.budget.is_some() {
        let own = Own::new(&job.id);
        let Some(files) = resume::selected(dest, &own, &job.files, &r.entries) else {
            // Ambiguity invalidates the whole generation. Leave it and
            // plan a fresh copy without importing any path from it.
            let name = record_name(r.generation);
            p.records.retain(|n| *n != name);
            p.left.push(Left {
                dir: vec![own.folder()],
                name,
                why: LeftReason::UnreadableRecord,
            });
            return Ok(maybe);
        };
        files
    } else {
        Vec::new()
    };
    p.closed = r.closed;
    p.record_read = Some(r.generation);
    for (i, mut e) in r.entries.into_iter().enumerate() {
        if let Some(b) = &mut p.budget {
            b.path(&e.dir)?;
            b.name(&e.file.name).map_err(lost)?;
            if let Some((report, _)) = &e.report {
                b.name(&report.name).map_err(lost)?;
            }
        }
        let current = if let Some(src) = source.as_deref_mut() {
            let file = selected.get(i).ok_or(Stop::RecordForOtherSource)?;
            if !resume::same_source(src, file, &e, job)? {
                p.lost.push(entry_report(&e, false));
                continue;
            }
            Some(*file)
        } else {
            None
        };
        let v = validate(dest, t, &e, &mut p.budget)?;
        for (dir, name) in v.unreadable {
            if !p.left.iter().any(|l| l.dir == dir && l.name == name) {
                p.left.push(Left {
                    dir,
                    name,
                    why: LeftReason::Unreadable,
                });
            }
        }
        let (file, report, candidates) = (v.file, v.report, v.candidates);
        let mut ok = file && report.unwrap_or(true);
        if ok && let Some(current) = current {
            let dir = v.dir.ok_or(Stop::DestinationDamaged)?;
            ok = resume::attributes(dest, dir, current, &e)?;
        }
        let line = entry_report(&e, ok);
        if ok {
            e.state = State::Published;
            p.kept.push(line);
            p.kept_entries.push(e);
            continue;
        }
        maybe.extend(candidates);
        // Half a partial pair: it does not count, and it stays where it is.
        if let Some((a, _)) = &e.report
            && file != report.unwrap_or(false)
        {
            let halves = [(file, &e.file.name), (report == Some(true), &a.name)];
            for (_, name) in halves.into_iter().filter(|(found, _)| *found) {
                p.left.push(Left {
                    dir: e.dir.clone(),
                    name: name.clone(),
                    why: LeftReason::PairIncomplete {
                        of: e.source.clone(),
                    },
                });
            }
        }
        p.lost.push(line);
    }
    Ok(maybe)
}

/// A file under a short name alone that matches a lost artifact may be a copy from an earlier
/// run (a checker dropped its long name) or may be the user's own: it is left and reported,
/// never removed. A kept file's own name is never one.
fn leave_maybe_copies<Dir>(maybe: Vec<MaybeCopy>, p: &mut Prepared<Dir>) {
    let kept_names: BTreeSet<(Vec<String>, String)> = p
        .kept_entries
        .iter()
        .flat_map(|e| {
            core::iter::once(&e.file)
                .chain(e.report.as_ref().map(|(a, _)| a))
                .map(|a| (e.dir.clone(), a.name.clone()))
        })
        .collect();
    for (dir, name, of) in maybe {
        let key = (dir.clone(), name.clone());
        if kept_names.contains(&key) || p.left.iter().any(|l| l.dir == dir && l.name == name) {
            continue;
        }
        p.left.push(Left {
            dir,
            name,
            why: LeftReason::MaybeEarlierCopy { of },
        });
    }
}

/// The report line of an earlier run's file.
fn entry_report(e: &record::Entry, ok: bool) -> FileReport {
    let outcome = match (&e.report, ok) {
        (_, false) => Outcome::NotAttempted,
        (None, true) => Outcome::AlreadyExported,
        (Some((r, d)), true) => Outcome::AlreadyPartial {
            partial: e.file.name.clone(),
            report: r.name.clone(),
            damage: *d,
        },
    };
    FileReport {
        source: e.source.clone(),
        dir: e.dir.clone(),
        name: e.file.name.clone(),
        name_changes: e.name_changes,
        renamed: e.renamed,
        outcome,
    }
}

/// A file that may be an earlier run's copy: its directory, its short name, and the final name
/// it may be a copy of.
type Candidate = (Vec<String>, String, String);

/// What [`validate`] found for one record entry.
struct Validated<Dir> {
    /// The actual containing directory when every component resolved.
    dir: Option<Dir>,
    /// The file is on the disk under its final name with the recorded length and digest.
    file: bool,
    /// The same for a partial pair's report (`None`: not a pair).
    report: Option<bool>,
    /// Possible earlier copies under a short name alone (see [`validate`]).
    candidates: Vec<Candidate>,
    /// Files it read that do not read ([`DestFault::Damaged`]): `(dir, name)`.
    unreadable: Vec<(Vec<String>, String)>,
}

/// Whether each file of a record entry (the file, and a pair's report) is on the disk under
/// its final name with the recorded length and digest. Only a fault that stops the job fails
/// the call: a file or directory that does not read does not validate, and goes on.
///
/// For an artifact not found under its final name it also answers the entries of its
/// directory that have no long name, a short name `sumi-fat` could have made for the final
/// name, and the recorded length and digest: `(dir, short name, final name)`. A cut inside a
/// rename and a checker that drops the long-name entries leave such a copy, but the user's
/// own file can look the same, so these are only reported ([`LeftReason::MaybeEarlierCopy`]).
fn validate<D: Destination>(
    dest: &mut D,
    target: D::Dir,
    e: &record::Entry,
    budget: &mut Option<Budget>,
) -> Result<Validated<D::Dir>, Stop> {
    let mut v = Validated {
        dir: None,
        file: false,
        report: e.report.as_ref().map(|_| false),
        candidates: Vec::new(),
        unreadable: Vec::new(),
    };
    let mut d = target;
    for (i, c) in e.dir.iter().enumerate() {
        // On FAT, open_dir also accepts case variants and 8.3 aliases.
        // Two distinct record paths could otherwise claim the same copy.
        let opened = if budget.is_some() {
            match dest.lookup(d, c) {
                Ok(Some(entry)) if entry.is_dir && entry.name == *c => dest.open_dir(d, c),
                Ok(_) => return Ok(v),
                Err(f) => Err(f),
            }
        } else {
            dest.open_dir(d, c)
        };
        match opened {
            Ok(n) => d = n,
            Err(DestFault::Damaged) => {
                // The directory holding it does not read: named, and the file is not counted.
                let above = e.dir.get(..i).unwrap_or_default().to_vec();
                v.unreadable.push((above, c.clone()));
                return Ok(v);
            }
            Err(f) => {
                soft::<()>(Err(f))?;
                return Ok(v);
            }
        }
    }
    v.dir = Some(d);
    let mut judge = |dest: &mut D, name: &str, len: u64, hash: &[u8; 32]| {
        let b = read_back(dest, d, name, len, hash)?;
        if b == Back::Unreadable {
            v.unreadable.push((e.dir.clone(), String::from(name)));
        }
        Ok::<bool, Stop>(b == Back::Same)
    };
    let file = judge(dest, &e.file.name, e.file.len, &e.file.hash)?;
    let report = match &e.report {
        Some((r, _)) => Some(judge(dest, &r.name, r.len, &r.hash)?),
        None => None,
    };
    let mut found = Vec::new();
    let mut unreadable_dir = None;
    if !file || report == Some(false) {
        let listing = match listing(dest, d, budget) {
            Ok(l) => l,
            Err(DestFault::Damaged) => {
                unreadable_dir = e.dir.split_last().map(|(l, a)| (a.to_vec(), l.clone()));
                Vec::new()
            }
            Err(f) => soft::<Vec<_>>(Err(f))?.unwrap_or_default(),
        };
        let missing = core::iter::once((&e.file, file))
            .chain(e.report.as_ref().map(|(r, _)| (r, report == Some(true))));
        for (a, ok) in missing {
            if ok {
                continue;
            }
            for x in &listing {
                if x.is_dir || x.alias.is_some() || x.len != a.len || !short_for(&x.name, &a.name) {
                    continue;
                }
                // Each candidate may retain another full path in
                // either the unreadable list or the possible copies.
                if let Some(b) = budget.as_mut() {
                    b.path(&e.dir)?;
                    b.name(&a.name).map_err(lost)?;
                }
                if judge(dest, &x.name, a.len, &a.hash)? {
                    found.push((e.dir.clone(), x.name.clone(), a.name.clone()));
                }
            }
        }
    }
    v.unreadable.extend(unreadable_dir);
    v.file = file;
    v.report = report;
    v.candidates = found;
    Ok(v)
}

/// Whether `short` (an 8.3 name with a numeric tail) could be the short name `sumi-fat` made
/// for the long name `long`: its basis starts with the long name's first letter or digit.
fn short_for(short: &str, long: &str) -> bool {
    let first = long
        .chars()
        .flat_map(char::to_uppercase)
        .find(|c| c.is_ascii_alphanumeric());
    short.contains('~') && first.is_some_and(|f| short.starts_with(f))
}

/// Whether the file `name` of `dir` reads back with `len` bytes and digest `hash`.
pub(crate) fn staged_ok<D: Destination>(
    dest: &mut D,
    dir: D::Dir,
    name: &str,
    len: u64,
    hash: &[u8; 32],
) -> Result<bool, Stop> {
    Ok(read_back(dest, dir, name, len, hash)? == Back::Same)
}

/// What reading a file back found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Back {
    /// `len` bytes with digest `hash`.
    Same,
    /// Missing, another length, other bytes, or a fault that is not damage.
    Differs,
    /// It does not read ([`DestFault::Damaged`]).
    Unreadable,
}

/// Reads the file `name` of `dir` back and compares it with `len` and `hash`. Only a fault
/// that stops the job fails the call.
fn read_back<D: Destination>(
    dest: &mut D,
    dir: D::Dir,
    name: &str,
    len: u64,
    hash: &[u8; 32],
) -> Result<Back, Stop> {
    let e = match dest.lookup(dir, name) {
        Ok(Some(e)) => e,
        Ok(None) => return Ok(Back::Differs),
        Err(DestFault::Damaged) => return Ok(Back::Unreadable),
        Err(f) => return soft::<()>(Err(f)).map(|_| Back::Differs),
    };
    if e.is_dir || e.len != len {
        return Ok(Back::Differs);
    }
    let mut h = record::hasher();
    let r = dest.read_file(dir, name, &mut |b| {
        h.update(b);
    });
    Ok(match r {
        Ok(n) if n == len && h.finalize().as_bytes() == hash => Back::Same,
        Ok(_) => Back::Differs,
        Err(DestFault::Damaged) => Back::Unreadable,
        Err(f) => soft::<()>(Err(f)).map(|_| Back::Differs)?,
    })
}

/// Where a source directory goes.
#[derive(Clone)]
struct Placed {
    path: Vec<String>,
    changes: u8,
    renamed: bool,
}

fn plan_files<D: Destination>(
    dest: &mut D,
    job: &Job,
    own: &Own,
    p: &mut Prepared<D::Dir>,
) -> Result<(), Stop> {
    let fid = dest.fidelity();
    let kept: BTreeSet<Vec<Vec<u8>>> = p.kept_entries.iter().map(|e| e.source.clone()).collect();
    let mut seen: BTreeSet<&Vec<Vec<u8>>> = BTreeSet::new();
    let mut src_dirs: BTreeMap<Vec<Vec<u8>>, Result<Placed, Refusal>> = BTreeMap::new();
    // The directories of files an earlier run published are those source directories' own,
    // so a resumed plan gives every other file the place the first run gave it. Each level's
    // name changes and rename are its own (and those above it), never a kept file's.
    let kept_dirs: Vec<(Vec<Vec<u8>>, Vec<String>)> = p
        .kept_entries
        .iter()
        .map(|e| {
            let parents = e.source.split_last().map_or(&[][..], |(_, p)| p).to_vec();
            (parents, e.dir.clone())
        })
        .collect();
    for (parents, dir) in kept_dirs {
        if parents.len() != dir.len() {
            continue;
        }
        let mut above = Placed {
            path: Vec::new(),
            changes: 0,
            renamed: false,
        };
        for (i, (comp, name)) in parents.iter().zip(&dir).enumerate() {
            let key = parents.get(..=i).unwrap_or_default().to_vec();
            if let Some(Ok(d)) = src_dirs.get(&key) {
                above = d.clone();
                continue;
            }
            let (mapped, ch) = dest.map_name(comp);
            let fold = dest.fold(name);
            let placed = Placed {
                path: dir.get(..=i).unwrap_or_default().to_vec(),
                changes: above.changes | ch,
                renamed: above.renamed || fold != dest.fold(&mapped),
            };
            let st = dir_state(dest, p, &above.path)?;
            st.names.insert(fold, Kind::PlannedDir(key.clone(), true));
            src_dirs.insert(key, Ok(placed.clone()));
            above = placed;
        }
    }
    let mut plan = Vec::new();
    for (index, f) in job.files.iter().enumerate() {
        if kept.contains(&f.path) {
            continue;
        }
        let mut pl = Planned {
            index,
            dir: Vec::new(),
            name: String::new(),
            name_changes: 0,
            renamed: false,
            refused: None,
        };
        let Some((last, parents)) = f.path.split_last() else {
            pl.refused = Some(Refusal::BadPath);
            plan.push(pl);
            continue;
        };
        // Only paths of Kura names the record's decoder takes back, so a resumed job reads
        // every entry it wrote.
        if f.path.len() > record::MAX_COMPONENTS || !f.path.iter().all(|c| record::kura_name(c)) {
            pl.refused = Some(Refusal::BadPath);
            plan.push(pl);
            continue;
        }
        if !seen.insert(&f.path) {
            pl.refused = Some(Refusal::Duplicate);
            plan.push(pl);
            continue;
        }
        if f.len > fid.max_file {
            pl.refused = Some(Refusal::TooLarge);
            plan.push(pl);
            continue;
        }
        // The directories above it, placed one by one from the top.
        let mut placed = Placed {
            path: Vec::new(),
            changes: 0,
            renamed: false,
        };
        let mut refused = None;
        for i in 0..parents.len() {
            let key = parents.get(..=i).unwrap_or_default().to_vec();
            if !src_dirs.contains_key(&key) {
                let r = place_dir(dest, job, own, p, &placed, &key)?;
                src_dirs.insert(key.clone(), r);
            }
            match src_dirs.get(&key) {
                Some(Ok(d)) => placed = d.clone(),
                Some(Err(r)) => {
                    refused = Some(*r);
                    break;
                }
                None => {}
            }
        }
        if let Some(r) = refused {
            pl.refused = Some(r);
            plan.push(pl);
            continue;
        }
        let (m, ch) = dest.map_name(last);
        if let Some(b) = &mut p.budget {
            b.path(&placed.path)?;
        }
        pl.dir = placed.path.clone();
        pl.name_changes = placed.changes | ch;
        pl.renamed = placed.renamed;
        match choose(dest, job, own, p, &placed.path, &m, Kind::PlannedFile)? {
            Ok((name, renamed)) => {
                if let Some(b) = &mut p.budget {
                    b.name(&name).map_err(lost)?;
                }
                pl.name = name;
                pl.renamed |= renamed;
            }
            Err(r) => pl.refused = Some(r),
        }
        plan.push(pl);
    }
    p.plan = plan;
    Ok(())
}

/// Places source directory `key` (its last component) below `parent`: an existing directory
/// with that name is merged into (nothing in it is replaced); a name taken by a file or by
/// another source directory gets a numbered name (or refuses, when the job skips collisions).
fn place_dir<D: Destination>(
    dest: &mut D,
    job: &Job,
    own: &Own,
    p: &mut Prepared<D::Dir>,
    parent: &Placed,
    key: &[Vec<u8>],
) -> Result<Result<Placed, Refusal>, Stop> {
    let Some(comp) = key.last() else {
        return Ok(Err(Refusal::BadPath));
    };
    let (m, ch) = dest.map_name(comp);
    let (name, renamed) = match choose(
        dest,
        job,
        own,
        p,
        &parent.path,
        &m,
        Kind::PlannedDir(key.to_vec(), false),
    )? {
        Ok(v) => v,
        Err(r) => return Ok(Err(r)),
    };
    let mut path = parent.path.clone();
    path.push(name);
    Ok(Ok(Placed {
        path,
        changes: parent.changes | ch,
        renamed: parent.renamed | renamed,
    }))
}

/// The planner's state of final directory `path`, listing it from the disk the first time
/// when it exists there.
pub(crate) fn dir_state<'a, D: Destination>(
    dest: &mut D,
    p: &'a mut Prepared<D::Dir>,
    path: &[String],
) -> Result<&'a mut DirPlan<D::Dir>, Stop> {
    if !p.dirs.contains_key(path) {
        if let Some(b) = &mut p.budget {
            b.path(path)?;
        }
        let Some((name, parent)) = path.split_last() else {
            return Err(Stop::BadTarget);
        };
        let fold = dest.fold(name);
        let parent_handle = match p.dirs.get(parent) {
            Some(DirPlan {
                handle: Some(h),
                names,
                ..
            }) if matches!(
                names.get(&fold),
                Some(Kind::ExistingDir(_) | Kind::PlannedDir(_, true))
            ) =>
            {
                Some(*h)
            }
            _ => None,
        };
        // An existing directory that does not read (damage): nothing is planned into it, and
        // the rest of the plan goes on (the disk takes no writes then: `Prepared::damaged`).
        let handle = match parent_handle {
            Some(h) => match dest.open_dir(h, name) {
                Ok(d) => Some(d),
                Err(DestFault::Damaged) => return damaged_dir(p, path),
                Err(f) => return Err(lost(f)),
            },
            None => None,
        };
        let mut names = BTreeMap::new();
        if let Some(h) = handle {
            names = match listed_names(dest, h, &mut p.budget) {
                Ok(l) => l,
                Err(DestFault::Damaged) => return damaged_dir(p, path),
                Err(f) => return Err(lost(f)),
            };
        }
        p.dirs.insert(
            path.to_vec(),
            DirPlan {
                handle,
                names,
                damaged: false,
            },
        );
    }
    p.dirs.get_mut(path).ok_or(Stop::BadTarget)
}

/// The planner's state of an existing directory that does not read.
fn damaged_dir<'a, Dir>(
    p: &'a mut Prepared<Dir>,
    path: &[String],
) -> Result<&'a mut DirPlan<Dir>, Stop> {
    let st = p.dirs.entry(path.to_vec()).or_insert_with(|| DirPlan {
        handle: None,
        names: BTreeMap::new(),
        damaged: true,
    });
    Ok(st)
}

/// `wanted` when it is free in `dir` (and not one of the engine's own names in the target),
/// else the first free numbered name, or a refusal when the job skips collisions; the chosen
/// name is taken as `kind`. A directory is free to a source directory when it exists on the
/// disk and no other source directory took it: the plan merges into it (nothing in it is
/// replaced), so a resumed job finds the directories an earlier run made.
fn choose<D: Destination>(
    dest: &mut D,
    job: &Job,
    own: &Own,
    p: &mut Prepared<D::Dir>,
    dir: &[String],
    wanted: &str,
    kind: Kind,
) -> Result<Result<(String, bool), Refusal>, Stop> {
    let max = super::names::Limit::of(&dest.fidelity());
    let top = dir.is_empty();
    // Candidates are judged against the folded names; `dir_state` is looked up once.
    dir_state(dest, p, dir)?;
    let state = p.dirs.get_mut(dir).ok_or(Stop::BadTarget)?;
    if state.damaged {
        return Ok(Err(Refusal::DamagedDirectory));
    }
    let is_dir = matches!(kind, Kind::PlannedDir(..));
    // Free, and whether it merges into an existing directory.
    let free = |s: &DirPlan<D::Dir>, n: &str| -> Option<bool> {
        if top && own.reserved(n) {
            return None;
        }
        match s.names.get(&dest.fold(n)) {
            None => Some(false),
            Some(Kind::ExistingDir(actual))
                if is_dir && actual.as_deref().is_none_or(|a| a == n) =>
            {
                Some(true)
            }
            Some(_) => None,
        }
    };
    let take = |s: &mut DirPlan<D::Dir>, n: &str, existing: bool| {
        let k = match &kind {
            Kind::PlannedDir(src, _) => Kind::PlannedDir(src.clone(), existing),
            k => k.clone(),
        };
        s.names.insert(dest.fold(n), k);
    };
    if let Some(existing) = free(state, wanted) {
        take(state, wanted, existing);
        return Ok(Ok((String::from(wanted), false)));
    }
    // One of the engine's own names: numbering keeps its prefix, so it gets a `_` first.
    let own_name;
    let wanted = if top && own.reserved(wanted) {
        own_name = super::names::cut(&alloc::format!("_{wanted}"), max);
        if let Some(existing) = free(state, &own_name) {
            take(state, &own_name, existing);
            return Ok(Ok((own_name, true)));
        }
        own_name.as_str()
    } else {
        wanted
    };
    if job.options.collisions == Collisions::Skip {
        return Ok(Err(Refusal::Collision));
    }
    for n in 2..=99_999u32 {
        let Some(c) = numbered(&*dest, wanted, n, max) else {
            continue;
        };
        if let Some(existing) = free(state, &c) {
            take(state, &c, existing);
            return Ok(Ok((c, true)));
        }
    }
    Ok(Err(Refusal::NoFreeName))
}

/// A kept entry's source directory, the directory it has on the disk, and its name changes.
/// What restart validation found on a disk: [`check`]'s answer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Checked {
    /// The job's newest valid record, if the disk holds one (its generation).
    pub record_generation: Option<u64>,
    /// Whether that record is the job's last: the export finished.
    pub closed: bool,
    /// Every file the record names that reads back now with its recorded length and digest
    /// ([`Outcome::AlreadyExported`], or [`Outcome::AlreadyPartial`] for a partial pair). Only
    /// these count as exported.
    pub kept: Vec<FileReport>,
    /// Every file the record names that does not ([`Outcome::NotAttempted`]): cut while being
    /// renamed, or changed or removed since. These are not on the disk as exported.
    pub lost: Vec<FileReport>,
    /// Files found and left where they are ([`Left`]).
    pub left: Vec<Left>,
    /// A read found damage on the disk ([`Prepared::damaged`]).
    pub damaged: bool,
}

/// Restart validation alone (the recovery spec's restart rule): reads this job's completion
/// record on `dest` and checks every file it names by reading it back, writing nothing. For a
/// volume that opens clean, [`prepare`] does the same before it plans; for a dirty one (FAT:
/// [`super::FatDestination::open_to_check`]) this is all recovery does, so the
/// user learns which files of an interrupted export are whole. `job` names the job (id,
/// source and target); its file list is not read.
pub fn check<D: Destination>(dest: &mut D, job: &Job) -> Result<Checked, Stop> {
    let probe = Job {
        files: Vec::new(),
        ..job.clone()
    };
    let p = prepare(dest, &probe)?;
    Ok(Checked {
        record_generation: p.record_read,
        closed: p.closed,
        kept: p.kept,
        lost: p.lost,
        left: p.left,
        damaged: p.damaged,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn next_after(reserve: (u64, u64), staged: [&str; 2], state: State) -> u64 {
        let mut r = record::tests::record();
        r.reserve = reserve;
        r.entries[0].state = state;
        r.entries[0].file.staging = staged[0].into();
        if let Some((a, _)) = &mut r.entries[0].report {
            a.staging = staged[1].into();
        }
        let mut p = Prepared::<()>::empty(None, 0);
        sort_staging(&Own::new(&[0; 16]), Some(&r), Vec::new(), &mut p);
        p.next_staging
    }

    /// Ruling 13, numbers never reused: the reservation's end and every entry's staging
    /// number each keep the next run past them, alone.
    #[test]
    fn the_next_number_passes_the_reservation_and_every_entry_alone() {
        let staged = ["00000001.TMP", "00000002.TMP"];
        assert_eq!(next_after((10, 20), staged, State::Published), 20);
        assert_eq!(next_after((1, 1), staged, State::Published), 3);
        assert_eq!(
            next_after((1, 1), ["00000007.TMP", "00000002.TMP"], State::Staged),
            8
        );
    }
}
