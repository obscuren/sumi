//! The recovery export's requests on the export disk (KuraFS 6K-6a; invariant K-E3): what
//! `kurafsd rescue` answers to `rescue::ExportAsk` (`rescue.rs` decodes it on a tree
//! connection and walks the source; this module holds the export's own steps), host-compiled.
//!
//! One connection carries one export (`sumi_proto::kura::rescue::export`'s docs):
//!
//! 1. [`Export::ask_inspect`]: the export disk looked at without `WRITE`; the candidate is kept
//!    for this connection, and its digest is what the operator confirms.
//! 2. [`Export::ask_admit`]: the operator's confirmation, the digest shown echoed. The consent
//!    is built here, at the moment the confirmation arrives (`Consent::confirmed`, on the
//!    monotonic clock), only for the candidate this connection was shown; the connection
//!    becomes the session's owner. Only a dirty FAT volume with matching
//!    copies can be admitted for a read-only check.
//! 3. Legacy Plan previews public data only. The interactive menu uses Select
//!    and a freshly checked source to issue one exact Review. A writable
//!    Kura open may settle earlier work on the destination after consent.
//!    No file is copied until the menu approves the plan (D05, D08, D30).
//! 4. [`Export::ask_end`]: the plan and its destination dropped (the device drops with it, so
//!    the disk is free), then the session ended.
//!
//! Any other order is refused (`ExportRefusal::Order`), and so is every request of a
//! connection that does not own the session. A closed connection drops what it held
//! ([`Export::connection_closed`]).

use std::collections::BTreeMap;

use sumi_kurafs_serve::export::{
    Access, AdmitRefusal, Candidate, Collisions, Consent, Destination, ExportOwner, FatDestination,
    FileRef, Format, Guarded, Job, KuraDestination, OpenRefusal, Options, Prepared, Refusal,
    Selection, SessionError, SessionState, SkipReason, SourceId, job_id, prepare_review,
};
use sumi_proto::kura::rescue::{
    ALIAS_MAX, CandidateView, ExportAccess, ExportAnswer, ExportFormat, ExportRefusal, LINE_MAX,
    PlanView, REASON_MAX, TEXT_MAX,
};

use super::{Export, ExportDisk, ExportLink};
use sumi_kurafs_serve::export::{Outcome, Source, prepare_verified, resume_id};

mod damage;

/// Per-admission identity. The serial changes even for a repeated
/// confirmation of the same volume on the same connection.
#[derive(Clone, Copy)]
pub struct Admission {
    pub conn: u64,
    pub digest: [u8; 32],
    pub generation: u64,
    pub serial: u64,
    pub access: Access,
}

/// A 7C plan reads an independently reopened source. A legacy Plan
/// request lacks this binding and cannot produce a runnable token.
pub struct Exact<'a> {
    pub source: &'a mut dyn Source,
    pub root: sumi_kurafs::RootId,
    pub installation: [u8; 16],
    pub owner: Option<(ExportOwner, [u8; 16])>,
    pub fresh: Option<[u8; 16]>,
}

/// The export disk's device as the session hands it out.
pub type Dev = Guarded<ExportDisk<ExportLink>>;

/// The session's destination, by the disk's format (boxed: each is large, and the Kura
/// engine instance about ten times the FAT volume).
pub enum Dest {
    Fat(
        Box<FatDestination<Dev>>,
        Prepared<<FatDestination<Dev> as Destination>::Dir>,
    ),
    Kura(
        Box<KuraDestination<Dev>>,
        Prepared<<KuraDestination<Dev> as Destination>::Dir>,
    ),
}

/// The held job, destination and plan. Only Select issues a review token.
pub struct Planned {
    pub job: Job,
    pub dest: Dest,
}

/// What `rescue.rs` gives a plan: the source it walked and the job's settings.
pub struct PlanAsk {
    /// The source cut (the mounted pool and its commit) and the directory walked.
    pub source: SourceId,
    pub dir: FileRef,
    /// What [`sumi_kurafs_serve::export::PublicAccess::select`] took and left.
    pub selection: Selection,
    /// The target folder's names on the export disk.
    pub target: Vec<String>,
    pub best_effort: bool,
    pub skip_collisions: bool,
    /// The zone FAT times are written in.
    pub zone: sumi_tz::Rule,
    /// The monotonic clock (the consent's) and the UTC time (the job's and the pool's).
    pub clock_ns: u64,
    pub wall_ns: u64,
}

/// Directory and record owner for public exports only (6K-4b ruling 5).
pub const OURS: ExportOwner = ExportOwner {
    uid: sumi_proto::rescue::RESCUE_UID,
    gid: sumi_proto::rescue::RESCUE_GID,
};

/// The planned export's per-connection state kept beside the sessions.
#[derive(Default)]
pub struct Asks {
    serial: u64,
    pub(super) admitted: Option<Admission>,
    /// The candidate each connection was last shown.
    pub(super) shown: BTreeMap<u64, Candidate>,
    /// The planned export and its owner.
    pub(super) planned: Option<(u64, Planned)>,
}

/// A refusal of `reason` saying `text` (one line, within its bound).
pub fn refused(reason: ExportRefusal, text: &str) -> ExportAnswer {
    ExportAnswer::Refused {
        reason,
        text: one_line(text, REASON_MAX),
    }
}

/// `s` as one line of at most `max` bytes: control characters as `?`, cut at a character.
fn one_line(s: &str, max: usize) -> String {
    let mut out = String::new();
    for c in s.chars().map(|c| if c.is_control() { '?' } else { c }) {
        if out.len() + c.len_utf8() > max {
            break;
        }
        out.push(c);
    }
    if out.is_empty() { "?".into() } else { out }
}

/// The class and sentence of an admission refusal.
pub fn admit_refusal(r: &AdmitRefusal) -> ExportAnswer {
    let reason = match r {
        AdmitRefusal::NotExportDisk
        | AdmitRefusal::SourceDisk
        | AdmitRefusal::Volume(_)
        | AdmitRefusal::CheckOnly(_) => ExportRefusal::Disk,
        AdmitRefusal::WrongIdentity | AdmitRefusal::Changed | AdmitRefusal::Expired => {
            ExportRefusal::Changed
        }
        AdmitRefusal::Busy => ExportRefusal::Busy,
    };
    refused(reason, r.message())
}

/// The candidate as the operator is shown it.
pub fn candidate_view(c: &Candidate) -> CandidateView {
    let id = c.identity();
    CandidateView {
        digest: id.digest,
        format: match id.format {
            Format::Fat32 => ExportFormat::Fat32,
            Format::Kura => ExportFormat::Kura,
        },
        access: match c.access() {
            Access::Write => ExportAccess::Write,
            Access::Check => ExportAccess::Check,
        },
        alias: one_line(&id.alias(), ALIAS_MAX),
        line: one_line(&id.describe(), LINE_MAX),
        note: match (c.access(), c.check_only()) {
            (Access::Write, _) => String::new(),
            (Access::Check, Some(r)) => one_line(AdmitRefusal::CheckOnly(r).message(), LINE_MAX),
            (Access::Check, None) => "This disk can only be checked.".into(),
        },
    }
}

/// Whether `sel` left out the folder itself, as not everyone may list it (`select_public`
/// skips it whole, under the empty path).
pub fn private_folder(sel: &Selection) -> bool {
    sel.files.is_empty()
        && sel
            .skipped
            .iter()
            .any(|s| s.path.is_empty() && s.why == SkipReason::Private)
}

/// The sentence of a file refused before anything of it is written.
pub fn refusal_text(r: Refusal) -> &'static str {
    match r {
        Refusal::TooLarge => "larger than the export disk can hold in one file",
        Refusal::Collision => "its name is taken and collisions are skipped",
        Refusal::NoFreeName => "no free numbered name was found",
        Refusal::Duplicate => "named twice",
        Refusal::BadPath => "its path cannot be kept",
        Refusal::DamagedDirectory => "its folder on the export disk does not read",
    }
}

/// A source path for the operator: names joined by `/`, bytes that are not UTF-8 and
/// control characters shown as `?`.
pub(crate) fn path_text(path: &[Vec<u8>]) -> String {
    let joined: Vec<String> = path
        .iter()
        .map(|n| {
            String::from_utf8_lossy(n)
                .chars()
                .map(|c| if c.is_control() { '?' } else { c })
                .collect()
        })
        .collect();
    if joined.is_empty() {
        ".".into()
    } else {
        joined.join("/")
    }
}

/// Lines of text up to [`TEXT_MAX`] bytes; a line that does not fit ends the text with `…`.
struct Text(String, bool);

impl Text {
    fn line(&mut self, s: &str) {
        if self.1 {
            return;
        }
        let need = s.len() + usize::from(!self.0.is_empty());
        if self.0.len() + need + 4 > TEXT_MAX {
            if !self.0.is_empty() {
                self.0.push('\n');
            }
            self.0.push('…');
            self.1 = true;
            return;
        }
        if !self.0.is_empty() {
            self.0.push('\n');
        }
        self.0.push_str(s);
    }
}

/// The most lines of each list the plan's text names.
const LIST_LINES: usize = 20;

/// The public operator's view of a plan. Count private skips without
/// exposing their names. A previous record on the destination is untrusted
/// and cannot authorize revealing a name either.
pub fn plan_view<Dir>(job: &Job, sel: &Selection, p: &Prepared<Dir>, damage: &str) -> PlanView {
    let planned: Vec<_> = p.plan.iter().filter(|f| f.refused.is_none()).collect();
    let refused: Vec<_> = p.plan.iter().filter(|f| f.refused.is_some()).collect();
    let private = sel
        .skipped
        .iter()
        .filter(|s| s.why == SkipReason::Private)
        .count();
    let other = sel.skipped.len() - private;
    let w = p.warnings;
    let mut t = Text(String::new(), false);
    let target = if job.target.is_empty() {
        "the export disk's top folder".to_string()
    } else {
        format!("\"{}\" on the export disk", job.target.join("/"))
    };
    t.line(&format!(
        "To copy into {target}: {} files, {} bytes ({} bytes free).",
        planned.len(),
        p.bytes,
        p.free
    ));
    let complete = p
        .kept
        .iter()
        .filter(|f| matches!(f.outcome, Outcome::AlreadyExported))
        .count();
    let partial = p.kept.len() - complete;
    if complete > 0 {
        t.line(&format!(
            "Already there from an earlier run of this export: {complete} files."
        ));
    }
    if partial > 0 {
        t.line(&format!(
            "Earlier partial copies with verified damage reports: {partial}."
        ));
    }
    if !p.lost.is_empty() {
        t.line(&format!(
            "Earlier copies that failed verification: {} files.",
            p.lost.len()
        ));
    }
    let renamed = planned.iter().filter(|f| f.renamed).count();
    if renamed > 0 {
        t.line(&format!(
            "Given a numbered name, as their name was taken: {renamed} files."
        ));
    }
    if !refused.is_empty() {
        t.line(&format!("Not copied: {} files.", refused.len()));
    }
    if private > 0 {
        let why = if job.account == OURS.uid {
            "only what everyone may read"
        } else {
            "owner access required"
        };
        t.line(&format!("Left out ({why}): {private} files and folders."));
    }
    if other > 0 {
        t.line(&format!(
            "Left out (symbolic links, folders too deep, or unreadable): {other} entries."
        ));
    }
    if !p.left.is_empty() {
        t.line(&format!(
            "Left where they are on the export disk: {} entries.",
            p.left.len()
        ));
    }
    let warning = w.text();
    for line in warning.lines().filter(|l| !l.is_empty()) {
        t.line(line);
    }
    if p.damaged {
        t.line("Damage found on the destination. Preserve earlier copies. Use another disk.");
    }
    // Put the counts, damage summary and mandatory warnings before
    // any detail lines, even for long, deeply nested paths.
    if !damage.is_empty() {
        t.line(damage);
    }
    for f in refused.iter().take(LIST_LINES) {
        let why = f.refused.map(refusal_text).unwrap_or("");
        t.line(&format!("  {}: {why}", path_text(&job.files[f.index].path)));
    }
    // Only selected names belong here. In particular do not display
    // names from other attempts or unverified destination records.
    for f in planned.iter().take(LIST_LINES) {
        let path = path_text(&job.files[f.index].path);
        let destination = f
            .dir
            .iter()
            .chain([&f.name])
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join("/");
        let safe = one_line(&destination, TEXT_MAX);
        t.line(&format!("  {path} -> {safe}"));
    }
    if planned.len() > LIST_LINES {
        t.line(&format!(
            "  ... and {} more files.",
            planned.len() - LIST_LINES
        ));
    }
    PlanView {
        files: planned.len() as u64,
        bytes: p.bytes,
        free: p.free,
        kept: complete as u64,
        lost: p.lost.len() as u64,
        refused: refused.len() as u64,
        renamed: renamed as u64,
        private: private as u64,
        skipped: other as u64,
        left: p.left.len() as u64,
        other_owners: w.other_owners,
        damaged: p.damaged,
        unprotected: w.unprotected,
        coarse_times: w.coarse_times,
        text: t.0,
    }
}

/// Only an interactive write plan needs a damage preview. A dirty
/// FAT volume permits verification of the matching prior record alone.
fn review_destination<D: Destination>(
    dest: &mut D,
    job: &Job,
    selection: &Selection,
    exact: Option<&mut Exact<'_>>,
    access: Access,
) -> Result<(Prepared<D::Dir>, PlanView), ExportAnswer> {
    let stopped = |s: sumi_kurafs_serve::export::Stop| refused(ExportRefusal::Stopped, s.message());
    let mut damage = String::new();
    let prepared = match exact {
        Some(binding) => {
            let p = prepare_verified(dest, job, binding.source).map_err(stopped)?;
            if access == Access::Write && !p.damaged {
                damage = damage::preview(binding.source, job, &p).map_err(stopped)?;
            }
            p
        }
        None => prepare_review(dest, job).map_err(stopped)?,
    };
    let mut view = plan_view(job, selection, &prepared, &damage);
    if access == Access::Check && !view.damaged {
        view.text = if prepared.record_generation().is_none() {
            "Read-only check. No matching export record. No files written.".into()
        } else {
            let partial = prepared.kept.len() as u64 - view.kept;
            format!(
                "Read-only check. Complete copies verified: {}. Partial copies with verified damage reports: {partial}. Failed verification: {}. No files written.",
                view.kept, view.lost
            )
        };
    }
    Ok((prepared, view))
}

/// The class and sentence of a session that cannot give its destination.
fn session_refusal(e: SessionError) -> ExportAnswer {
    match e {
        SessionError::Expired => refused(ExportRefusal::Changed, AdmitRefusal::Expired.message()),
        SessionError::Stale(_) => refused(
            ExportRefusal::Stale,
            "The export disk changed or was removed after it was confirmed. Look at it again.",
        ),
        SessionError::NotAdmitted | SessionError::Format => order("Confirm the export disk first."),
    }
}

fn order(text: &str) -> ExportAnswer {
    refused(ExportRefusal::Order, text)
}

impl Export {
    /// Step 1 (module docs): what the export disk is, kept for `conn`; no disk; or why it
    /// cannot be exported to.
    pub fn ask_inspect(&mut self, conn: u64) -> ExportAnswer {
        self.asks.shown.remove(&conn);
        match self.inspect() {
            Ok(c) => {
                let view = candidate_view(&c);
                self.asks.shown.insert(conn, c);
                ExportAnswer::Candidate(view)
            }
            Err(AdmitRefusal::Volume(OpenRefusal::Device(sumi_fat::DeviceError::Gone))) => {
                ExportAnswer::NoDisk
            }
            Err(r) => admit_refusal(&r),
        }
    }

    /// Step 2 (module docs): the operator confirmed the disk `conn` was shown by its
    /// `digest`, for `access`, at `clock_ns` (the monotonic clock). The candidate is spent:
    /// another confirmation needs another look.
    pub fn ask_admit(
        &mut self,
        conn: u64,
        digest: [u8; 32],
        access: ExportAccess,
        clock_ns: u64,
    ) -> ExportAnswer {
        let Some(candidate) = self.asks.shown.remove(&conn) else {
            return order("Look at the export disk first.");
        };
        if candidate.identity().digest != digest {
            return admit_refusal(&AdmitRefusal::WrongIdentity);
        }
        let access = match (access, candidate.access()) {
            (ExportAccess::Write, Access::Write) => Access::Write,
            (ExportAccess::Check, Access::Check) => Access::Check,
            _ => {
                return refused(
                    ExportRefusal::Disk,
                    "Use only the access offered for this disk.",
                );
            }
        };
        let Some(serial) = self.asks.serial.checked_add(1) else {
            return order("Restart recovery before admitting another disk.");
        };
        let digest = candidate.identity().digest;
        let generation = candidate.identity().generation.unwrap_or(0);
        let consent = Consent::confirmed(candidate.identity(), access, clock_ns);
        // Admission expires the previous session before testing the slot.
        // Classify a repeated step only after that check. A live holder
        // keeps its original consent and deadline, even after another look.
        match self.admit(candidate, consent, conn, clock_ns).map(|_| ()) {
            Ok(()) => {
                self.asks.serial = serial;
                self.asks.admitted = Some(Admission {
                    conn,
                    digest,
                    generation,
                    serial,
                    access,
                });
                ExportAnswer::Admitted
            }
            Err(AdmitRefusal::Busy) if self.session(conn).is_some() => {
                order("End the current export first.")
            }
            Err(r) => admit_refusal(&r),
        }
    }

    /// Whether `conn` may plan now: it owns an admitted session and has planned nothing yet.
    /// The refusal to answer otherwise.
    pub fn may_plan(&mut self, conn: u64) -> Result<(), ExportAnswer> {
        if self.asks.planned.as_ref().is_some_and(|(o, _)| *o == conn) {
            return Err(order("This export is already planned."));
        }
        match self.session(conn).map(|s| s.state()) {
            Some(SessionState::Admitted) => Ok(()),
            Some(SessionState::Expired) => Err(session_refusal(SessionError::Expired)),
            Some(SessionState::Stale(s)) => Err(session_refusal(SessionError::Stale(s))),
            _ => Err(order("Confirm the export disk first.")),
        }
    }

    /// Step 3 (module docs): the destination opened and the job planned; kept for the run.
    /// Past the order check, a destination that cannot be opened or a plan that stopped ends
    /// the session (one destination per session; the disk is let go): look at it again.
    pub fn ask_plan(&mut self, conn: u64, ask: PlanAsk) -> ExportAnswer {
        self.make_plan(conn, ask, None)
    }

    /// Return the disk consent belonging to this connection. The digest
    /// alone cannot transfer admission to a different caller.
    pub fn admission(&self, conn: u64) -> Option<Admission> {
        self.asks.admitted.filter(|a| a.conn == conn)
    }

    /// Take the checked plan exactly once and only from a live writer.
    pub fn take_plan(&mut self, conn: u64) -> Option<Planned> {
        let session = self.session(conn)?;
        if session.access() != Access::Write || session.state() != SessionState::Open {
            return None;
        }
        self.asks
            .planned
            .take_if(|(owner, _)| *owner == conn)
            .map(|(_, plan)| plan)
    }

    /// Reserve one plan for the admitted connection. An [`Exact`] source
    /// allows verification of earlier copies. Without one the legacy
    /// request can only preview. A planning failure releases the disk.
    pub fn make_plan(&mut self, conn: u64, ask: PlanAsk, exact: Option<Exact<'_>>) -> ExportAnswer {
        if let Err(a) = self.may_plan(conn) {
            return a;
        }
        match self.plan(conn, ask, exact) {
            Ok((planned, view)) => {
                self.asks.planned = Some((conn, planned));
                ExportAnswer::Planned(view)
            }
            Err(a) => {
                self.let_go(conn);
                a
            }
        }
    }

    /// [`Export::ask_plan`] past its order check.
    fn plan(
        &mut self,
        conn: u64,
        ask: PlanAsk,
        mut exact: Option<Exact<'_>>,
    ) -> Result<(Planned, PlanView), ExportAnswer> {
        let session = self
            .session(conn)
            .ok_or_else(|| order("Confirm the export disk first."))?;
        let mut job = Job {
            id: job_id(ask.source, ask.dir, &ask.target),
            source: ask.source,
            target: ask.target,
            files: ask.selection.files.clone(),
            now_ns: ask.wall_ns,
            account: OURS.uid,
            options: Options {
                best_effort: ask.best_effort,
                collisions: if ask.skip_collisions {
                    Collisions::Skip
                } else {
                    Collisions::Rename
                },
                ..Options::default()
            },
        };
        let account = exact
            .as_ref()
            .and_then(|b| b.owner)
            .map_or(OURS, |owner| owner.0);
        if let Some(binding) = exact.as_ref() {
            job.account = account.uid;
            job.id = resume_id(
                &job,
                ask.dir,
                binding.root,
                binding.installation,
                binding.owner.map(|owner| owner.1),
                session.identity(),
                binding.fresh,
            );
        }
        // The source walk and reopen can be slow. Test the first
        // consent at the actual open, before any destination cleanup.
        #[cfg(target_os = "sumi")]
        let now = sumi_rt::clock_get().max(ask.clock_ns);
        #[cfg(not(target_os = "sumi"))]
        let now = ask.clock_ns;
        let (dest, view) = match session.identity().format {
            Format::Fat32 => {
                let mut d = Box::new(session.open(ask.zone, now).map_err(session_refusal)?);
                let (p, v) = review_destination(
                    &mut *d,
                    &job,
                    &ask.selection,
                    exact.as_mut(),
                    session.access(),
                )?;
                (Dest::Fat(d, p), v)
            }
            Format::Kura => {
                let mut d = Box::new(
                    session
                        .open_kura_at(account, now, ask.wall_ns)
                        .map_err(session_refusal)?,
                );
                let (p, v) = review_destination(
                    &mut *d,
                    &job,
                    &ask.selection,
                    exact.as_mut(),
                    session.access(),
                )?;
                (Dest::Kura(d, p), v)
            }
        };
        Ok((Planned { job, dest }, view))
    }

    /// Step 4 (module docs): what `conn` held let go, the disk freed. Asked by a connection
    /// that holds nothing, it ends nothing and still answers `Ended`.
    pub fn ask_end(&mut self, conn: u64) -> ExportAnswer {
        self.let_go(conn);
        ExportAnswer::Ended
    }

    /// Drops what `conn` held: its candidate, its plan and destination (the device first, so
    /// the slot frees), then its session.
    pub(super) fn let_go(&mut self, conn: u64) {
        self.asks.shown.remove(&conn);
        self.asks.admitted.take_if(|a| a.conn == conn);
        if self.asks.planned.as_ref().is_some_and(|(o, _)| *o == conn) {
            self.asks.planned = None;
        }
        self.sessions.end(conn);
    }

    /// The planned export held on this connection, before Run consumes it.
    pub fn planned(&self, conn: u64) -> Option<&Planned> {
        self.asks
            .planned
            .as_ref()
            .filter(|(o, _)| *o == conn)
            .map(|(_, p)| p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A text stops at its bound with `…` and takes nothing after; every line it took is
    /// whole.
    #[test]
    fn the_text_stops_at_its_bound() {
        let mut t = Text(String::new(), false);
        let line = "x".repeat(1000);
        for _ in 0..40 {
            t.line(&line);
        }
        t.line("after");
        assert!(t.1);
        assert!(t.0.len() <= TEXT_MAX, "{}", t.0.len());
        assert!(t.0.ends_with("\n…"));
        assert_eq!(t.0.matches(&line).count(), (TEXT_MAX - 4) / 1001);
        assert!(!t.0.contains("after"));
        // Exactly at the bound's edge: a line that fits with room for the mark is taken.
        let mut t = Text(String::new(), false);
        t.line(&"y".repeat(TEXT_MAX - 4));
        assert!(!t.1 && t.0.len() == TEXT_MAX - 4);
        t.line("");
        assert!(t.1 && t.0.ends_with('…'));
    }

    /// Only a selection that left out its own folder as private is the private folder.
    #[test]
    fn a_private_folder_is_one_left_out_whole() {
        use sumi_kurafs_serve::export::Skipped;
        let skip = |path: Vec<Vec<u8>>, why| Skipped { path, why };
        let whole = Selection {
            files: Vec::new(),
            skipped: vec![skip(Vec::new(), SkipReason::Private)],
        };
        assert!(private_folder(&whole));
        for skipped in [
            vec![],
            vec![skip(vec![b"a".to_vec()], SkipReason::Private)],
            vec![skip(Vec::new(), SkipReason::Symlink)],
        ] {
            assert!(!private_folder(&Selection {
                files: Vec::new(),
                skipped,
            }));
        }
    }

    /// One line: control characters shown as `?`, cut at a character within the bound,
    /// never empty.
    #[test]
    fn one_line_is_one_bounded_line() {
        assert_eq!(one_line("a\nb\tc", 64), "a?b?c");
        assert_eq!(one_line("ééé", 5), "éé");
        assert_eq!(one_line("abc", 3), "abc");
        assert_eq!(one_line("", 8), "?");
        assert_eq!(path_text(&[]), ".");
        assert_eq!(
            path_text(&[b"a".to_vec(), b"b\x01\xff".to_vec()]),
            "a/b?\u{fffd}"
        );
    }
}
