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
//!    becomes the session's owner. A check-only admission is refused (Cancel only: a ruling
//!    the owner has not seen, owner question Q3 of 6K-6 open).
//! 3. [`Export::ask_plan`]: the session's one destination opened by the disk's format (FAT32:
//!    `Session::open` with the pool's zone; Kura: `Session::open_kura_at`, what the export
//!    makes owned by the recovery console's identity, 6K-4b ruling 5), and `prepare` run over
//!    the job `rescue.rs` selected: reads only. The plan, its job and its destination are kept
//!    for 6K-6b's run.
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
    Selection, SessionError, SessionState, SkipReason, SourceId, job_id, prepare,
};
use sumi_proto::kura::rescue::{
    ALIAS_MAX, CandidateView, ExportAccess, ExportAnswer, ExportFormat, ExportRefusal, LINE_MAX,
    PlanView, REASON_MAX, TEXT_MAX,
};

use super::{Export, ExportDisk, ExportLink};

/// The export disk's device as the session hands it out.
pub type Dev = Guarded<ExportDisk<ExportLink>>;

/// The session's destination, by the disk's format (boxed: each is large, and the Kura
/// engine instance about ten times the FAT volume).
// Held for 6K-6b's run, which reads it; until then nothing looks inside.
#[allow(dead_code)]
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

/// A planned export, held for its run (6K-6b): the job, its destination and its plan.
#[cfg_attr(not(test), allow(dead_code))]
pub struct Planned {
    pub job: Job,
    pub dest: Dest,
}

/// What `rescue.rs` gives a plan: the source it walked and the job's settings.
pub struct PlanAsk {
    /// The source cut (the mounted pool and its commit) and the directory walked.
    pub source: SourceId,
    pub dir: FileRef,
    /// What [`sumi_kurafs_serve::export::select_public`] took and left.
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

/// What an export made on a Kura export disk belongs to: the recovery console's identity
/// (6K-4b ruling 5: the account the export was opened for).
pub const OURS: ExportOwner = ExportOwner {
    uid: sumi_proto::rescue::RESCUE_UID,
    gid: sumi_proto::rescue::RESCUE_GID,
};

/// The planned export's per-connection state kept beside the sessions.
#[derive(Default)]
pub struct Asks {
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
fn path_text(path: &[Vec<u8>]) -> String {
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

/// The operator's view of a plan.
pub fn plan_view<Dir>(job: &Job, sel: &Selection, p: &Prepared<Dir>) -> PlanView {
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
    if !p.kept.is_empty() {
        t.line(&format!(
            "Already there from an earlier run of this export: {} files.",
            p.kept.len()
        ));
    }
    if !p.lost.is_empty() {
        t.line(&format!(
            "Copied again, as an earlier run's copy did not check out: {} files.",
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
        for f in refused.iter().take(LIST_LINES) {
            let why = f.refused.map(refusal_text).unwrap_or("");
            t.line(&format!("  {}: {why}", path_text(&job.files[f.index].path)));
        }
    }
    if private > 0 {
        t.line(&format!(
            "Left out, as not everyone may read them (the recovery console copies only what \
             everyone may read): {private} files and folders."
        ));
        for s in sel
            .skipped
            .iter()
            .filter(|s| s.why == SkipReason::Private)
            .take(LIST_LINES)
        {
            t.line(&format!("  {}", path_text(&s.path)));
        }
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
        for l in p.left.iter().take(LIST_LINES) {
            t.line(&format!("  {}", one_line(&l.text(), 400)));
        }
    }
    let warning = w.text();
    for line in warning.lines().filter(|l| !l.is_empty()) {
        t.line(line);
    }
    if p.damaged {
        t.line(
            "The export disk has damage, so nothing would be written to it. Format it on \
             another computer and export again.",
        );
    }
    PlanView {
        files: planned.len() as u64,
        bytes: p.bytes,
        free: p.free,
        kept: p.kept.len() as u64,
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
        let access = match access {
            ExportAccess::Write => Access::Write,
            // Cancel only for a disk that can be checked only (6K-6 owner question Q3).
            ExportAccess::Check => {
                return refused(
                    ExportRefusal::Disk,
                    "The recovery console does not check export disks: check it on another \
                     computer.",
                );
            }
        };
        let consent = Consent::confirmed(candidate.identity(), access, clock_ns);
        match self.admit(candidate, consent, conn, clock_ns) {
            Ok(_) => ExportAnswer::Admitted,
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
        if let Err(a) = self.may_plan(conn) {
            return a;
        }
        match self.plan(conn, ask) {
            Ok((planned, view)) => {
                self.asks.planned = Some((conn, planned));
                ExportAnswer::Planned(view)
            }
            Err(a) => {
                self.sessions.end(conn);
                a
            }
        }
    }

    /// [`Export::ask_plan`] past its order check.
    fn plan(&mut self, conn: u64, ask: PlanAsk) -> Result<(Planned, PlanView), ExportAnswer> {
        let session = self
            .session(conn)
            .ok_or_else(|| order("Confirm the export disk first."))?;
        let job = Job {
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
        let stopped =
            |s: sumi_kurafs_serve::export::Stop| refused(ExportRefusal::Stopped, s.message());
        let (dest, view) = match session.identity().format {
            Format::Fat32 => {
                let mut d = Box::new(
                    session
                        .open(ask.zone, ask.clock_ns)
                        .map_err(session_refusal)?,
                );
                let p = prepare(&mut *d, &job).map_err(stopped)?;
                let v = plan_view(&job, &ask.selection, &p);
                (Dest::Fat(d, p), v)
            }
            Format::Kura => {
                let mut d = Box::new(
                    session
                        .open_kura_at(OURS, ask.clock_ns, ask.wall_ns)
                        .map_err(session_refusal)?,
                );
                let p = prepare(&mut *d, &job).map_err(stopped)?;
                let v = plan_view(&job, &ask.selection, &p);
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
        if self.asks.planned.as_ref().is_some_and(|(o, _)| *o == conn) {
            self.asks.planned = None;
        }
        self.sessions.end(conn);
    }

    /// The planned export `conn` holds, if any (6K-6b runs it; the tests look at it).
    #[cfg_attr(not(test), allow(dead_code))]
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
