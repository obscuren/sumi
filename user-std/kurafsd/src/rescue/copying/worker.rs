//! The worker owns both disk views and every file object for the run.
//! Only a stop flag and a fixed-size progress sample cross back into the
//! serving loop. The engine is responsible for closing a staged batch
//! safely on cancellation. Cancellation cannot promise rollback.

use super::*;
use crate::export::wire::{Dest, Planned, path_text, refusal_text};
use std::sync::atomic::AtomicBool;
use std::thread::{self, JoinHandle};
use sumi_kurafs_serve::export::{Outcome, Progress, Report, Watch, execute_watched};

#[derive(Default)]
struct Shared {
    stop: AtomicBool,
    progress: Mutex<Progress>,
}

struct Observer(Arc<Shared>);
impl Watch for Observer {
    fn should_stop(&mut self) -> bool {
        self.0.stop.load(Ordering::Acquire)
    }
    fn progress(&mut self, now: Progress) {
        if let Ok(mut p) = self.0.progress.lock() {
            *p = now;
        }
    }
}

pub(super) struct Task {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<String>>,
    result: Option<String>,
}

impl Drop for Task {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        if let Some(worker) = self.thread.take() {
            let _ = worker.join();
        }
    }
}

impl Task {
    pub(super) fn poll(&mut self, cancel: bool) -> ExportAnswer {
        if cancel {
            self.shared.stop.store(true, Ordering::Release);
        }
        if self.thread.as_ref().is_some_and(JoinHandle::is_finished) {
            let worker = self.thread.take().unwrap();
            self.result = Some(worker.join().unwrap_or_else(|_| {
                "Worker stopped. Completion is unknown. Check the disk before retrying.".into()
            }));
        }
        if let Some(text) = &self.result {
            return ExportAnswer::Progress {
                done: true,
                text: text.clone(),
            };
        }
        let p = self.shared.progress.lock().map(|p| *p).unwrap_or_default();
        let phase = if self.shared.stop.load(Ordering::Acquire) {
            "Stopping safely"
        } else {
            "Copying"
        };
        ExportAnswer::Progress {
            done: false,
            text: format!(
                "{phase}. Files attempted: {} of {}. Bytes read: {} of {}.",
                p.files_done, p.files_total, p.bytes_done, p.bytes_total
            ),
        }
    }
}

/// Open in the new thread so no unverified file handle or authority
/// crosses from a mounted tree into the worker. Compare the entire
/// ordered selection before any destination staging or cleanup.
pub(super) fn start<D: Disk + Send + 'static>(
    disk: D,
    plan: Planned,
    review: Box<Review>,
    who: Who,
) -> std::io::Result<Task> {
    let shared = Arc::new(Shared::default());
    let mut watch = Observer(shared.clone());
    let handle = thread::Builder::new()
        .name("export".into())
        .stack_size(2 << 20)
        .spawn(move || {
            let Some(mut pool) = reopen(disk, &review, &plan, &who) else {
                return "The selected source could not be verified. No copy started.".to_owned();
            };
            if watch.should_stop() {
                return "Cancelled before copying.".to_owned();
            }
            let mut source = PoolSource {
                pool: &mut pool,
                view: View::Live,
            };
            let report = match plan.dest {
                Dest::Fat(d, p) => execute_watched(&mut source, *d, &plan.job, p, &mut watch),
                Dest::Kura(d, p) => execute_watched(&mut source, *d, &plan.job, p, &mut watch),
            };
            summary(&report, review.skipped)
        })?;
    Ok(Task {
        shared,
        thread: Some(handle),
        result: None,
    })
}

fn reopen<D: Disk>(disk: D, review: &Review, plan: &Planned, who: &Who) -> Option<Pool<D>> {
    let mut pool = Pool::open(disk, Mode::ReadOnly).ok()?;
    if Cut::read(&pool, review.owner.is_some())? != review.cut {
        return None;
    }
    let dir = review.dir;
    let selected = if let Some((uid, home)) = review.owner {
        let (found, selection) =
            Selection::for_owner(&mut pool, &review.login, uid, home, &review.path).ok()?;
        if found != dir {
            return None;
        }
        selection
    } else {
        // Only a public directory with checked ancestry on this exact
        // immutable root could have produced the review.
        PublicAccess::new(who)
            .select(&mut pool, View::Live, dir.vol, dir.obj, true)
            .ok()?
    };
    (selected.files == plan.job.files && selected.skipped.len() == review.skipped).then_some(pool)
}

/// Counts always cover the entire selection. The detail block is bounded
/// by the protocol and uses only paths authorized for this job.
fn summary(report: &Report, skipped: usize) -> String {
    let (mut verified, mut partial, mut refused, mut unfinished) = (0, 0, 0, 0);
    let mut lines = String::new();
    let mut omitted = 0usize;
    for f in &report.files {
        // A partial pair can have a different collision suffix from
        // the intended full copy. Show the actual names from publication.
        let display = |name: &str| {
            let path = f
                .dir
                .iter()
                .map(String::as_str)
                .chain([name])
                .collect::<Vec<_>>()
                .join("/");
            path.chars()
                .map(|c| if c.is_control() { '?' } else { c })
                .collect::<String>()
        };
        let mut target = display(&f.name);
        let outcome = match &f.outcome {
            Outcome::Exported => {
                verified += 1;
                "verified"
            }
            Outcome::AlreadyExported => {
                verified += 1;
                "verified earlier copy"
            }
            Outcome::Partial {
                partial: name,
                report,
                damage,
            }
            | Outcome::AlreadyPartial {
                partial: name,
                report,
                damage,
            } => {
                partial += 1;
                target = format!(
                    "{} and {} ({} unreadable bytes)",
                    display(name),
                    display(report),
                    damage.unreadable
                );
                "partial with damage report"
            }
            Outcome::Refused(r) => {
                refused += 1;
                refusal_text(*r)
            }
            other => {
                unfinished += 1;
                match other {
                    Outcome::Damaged(damage) => {
                        target =
                            format!("{} unreadable bytes of {}", damage.unreadable, damage.len);
                        "left out"
                    }
                    Outcome::NoSpace => "out of space",
                    Outcome::SourceError(SourceFault::DamageMapTooLarge) => {
                        "too many ranges to verify safely"
                    }
                    Outcome::SourceError(_) => "source error",
                    Outcome::DestinationError(_) => "destination error",
                    Outcome::VerifyFailed => "verification failed",
                    Outcome::Unconfirmed => "publication unconfirmed",
                    _ => "unfinished",
                }
            }
        };
        let line = format!("\n{} -> {target} ({outcome})", path_text(&f.source));
        if lines.len() + line.len() <= rescue::TEXT_MAX - 1024 {
            lines.push_str(&line);
        } else {
            omitted += 1;
        }
    }
    let status = report
        .stopped
        .as_ref()
        .map_or("Copy finished.", |why| why.message());
    let mut text = format!(
        "{status}\nVerified: {verified}. Partial: {partial}. Skipped: {skipped}. Refused: {refused}. Unfinished: {unfinished}."
    );
    if omitted > 0 {
        text.push_str(&format!("\n{omitted} more entries omitted."));
    }
    text.push_str(&lines);
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use sumi_kurafs_serve::export::{DamageSummary, FileReport};

    #[test]
    fn report_names_both_numbered_artifacts_and_never_credits_a_partial_file() {
        let partial = "notes (2).partial".to_owned();
        let report = "notes (2).damage.txt".to_owned();
        let damage = DamageSummary {
            len: 1024,
            unreadable: 32,
            holes: 0,
        };
        for outcome in [
            Outcome::Partial {
                partial: partial.clone(),
                report: report.clone(),
                damage,
            },
            Outcome::AlreadyPartial {
                partial: partial.clone(),
                report: report.clone(),
                damage,
            },
        ] {
            let r = Report {
                files: vec![FileReport {
                    source: vec![b"notes".to_vec()],
                    dir: vec!["docs\n".into()],
                    name: "notes".into(),
                    name_changes: 0,
                    renamed: false,
                    outcome,
                }],
                ..Default::default()
            };
            let text = summary(&r, 0);
            assert!(text.contains("Verified: 0. Partial: 1."), "{text}");
            assert!(text.contains("docs?/notes (2).partial"), "{text}");
            assert!(text.contains("docs?/notes (2).damage.txt"), "{text}");
            assert!(text.contains("32 unreadable bytes"), "{text}");
        }
    }
}
