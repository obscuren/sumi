//! `kura status PATH`: the owner's integrity evidence for one file
//! (design Q9, plan 6I-6). Pages are buffered privately and shown only
//! once every page matched the first one's binding. A changed file answers
//! `RESTART` (`BUSY`) on a continuation: every page so far is discarded and
//! the report starts again, a bounded number of times. Mixed pages are
//! never shown.
use sumi_proto::{
    BAD_MESSAGE, BUSY, Status,
    kura::integrity::{Detail, Issue, Page, RESTART, Repair, Replicas, Request, State, Verified},
};

pub(super) struct Report {
    summary: Page,
    details: Vec<Detail>,
}

/// Pages one report may take, restarts included. The service sends at
/// most 16 rows a page and few rows a file, so this only bounds a
/// misbehaving server.
const MAX_PAGES: usize = 64;
/// Fresh starts after the file changed between pages.
const MAX_RESTARTS: usize = 3;

pub(super) fn collect(
    mut fetch: impl FnMut(&Request) -> Result<Page, Status>,
) -> Result<Report, Status> {
    let mut restarts = 0;
    let mut q = Request::default();
    let mut summary: Option<Page> = None;
    let mut details = Vec::new();
    let mut pages = 0;
    loop {
        if pages == MAX_PAGES {
            return Err(BUSY);
        }
        pages += 1;
        let mut page = match fetch(&q) {
            // Only a continuation can go stale. Drop everything seen.
            Err(RESTART) if q.cursor != 0 && restarts < MAX_RESTARTS => {
                restarts += 1;
                q = Request::default();
                summary = None;
                details.clear();
                continue;
            }
            result => result?,
        };
        let next = page.next(&q)?;
        details.append(&mut page.details);
        // Apart from the continuation fields and the rows, every field
        // belongs to the binding. A changed one is a broken reply.
        page.cursor = 0;
        page.more = false;
        if summary.as_ref().is_some_and(|first| first != &page) {
            return Err(BAD_MESSAGE);
        }
        let Some(next) = next else {
            return Ok(Report {
                summary: page,
                details,
            });
        };
        summary = Some(page);
        q = next;
    }
}

/// The line `status PATH` adds when the public state is read-only: a read-only mount keeps
/// its evidence in memory only and loses it at unmount (6I-10, design Q10).
pub(super) const UNSAVED: &str = "The pool is read-only: this evidence is not saved.";

/// What the public state, asked after the report, adds to it: [`UNSAVED`] for a read-only
/// pool, nothing for any other answer.
pub(super) fn unsaved(health: &sumi_proto::kura::Page) -> Option<&'static str> {
    use sumi_proto::kura::{PoolState, Row};
    match health.row {
        Row::Health {
            state: PoolState::ReadOnly,
            ..
        } if health.next == 0 => Some(UNSAVED),
        _ => None,
    }
}

const SECOND: u64 = 1_000_000_000;
/// 2000-01-01 UTC: the service never dates evidence earlier.
const FIRST: u64 = 946_684_800 * SECOND;

/// A whole number of the largest fitting unit.
fn age(ns: u64) -> String {
    let s = ns / SECOND;
    match s {
        0..120 => format!("{s} seconds"),
        120..7200 => format!("{} minutes", s / 60),
        7200..172_800 => format!("{} hours", s / 3600),
        _ => format!("{} days", s / 86_400),
    }
}

/// The state word and one plain line explaining it.
fn state(p: &Page) -> (&'static str, String) {
    match p.state {
        State::Unknown => (
            "unknown",
            "There is no current evidence about this file.".into(),
        ),
        State::NeverVerified => (
            "not checked",
            "No read or scrub has checked the current contents yet.".into(),
        ),
        State::PartiallyVerified => (
            "partly checked",
            format!(
                "{} of {} bytes were read back and matched.",
                p.verified_bytes, p.binding.length
            ),
        ),
        State::Verified => ("verified", "Every byte was read back and matched.".into()),
        State::Damaged => (
            "damaged",
            "Some bytes could not be read back correctly.".into(),
        ),
        State::RepairedAndVerified => (
            "repaired",
            "Damage was fixed from a good copy and checked again.".into(),
        ),
    }
}

impl Report {
    /// `path` is the caller's own argument, `now` the local wall time if
    /// known, `zone` the display zone.
    pub(super) fn show(
        self,
        path: &str,
        now: Option<u64>,
        zone: &sumi_tz::Rule,
        mut line: impl FnMut(String),
    ) {
        let p = &self.summary;
        let (word, why) = state(p);
        line(format!("{path:?}: {word}. {why}"));
        line(match p.replicas {
            Replicas::Healthy => format!("Copies: all {} good.", p.expected_copies),
            Replicas::Degraded => format!(
                "Copies: {} expected, at least one is damaged or missing.",
                p.expected_copies
            ),
            Replicas::Unavailable => "Copies: none could be read.".into(),
            Replicas::Unknown => format!("Copies: {} expected, not yet read.", p.expected_copies),
        });
        match p.repair {
            Repair::None => {}
            Repair::Pending => line("Repair: waiting to run.".into()),
            Repair::Verified => line("Repair: done and checked.".into()),
            Repair::Failed => line("Repair: failed, no good copy was found.".into()),
        }
        // The service dates only with its validated clock, never before
        // 2000. A record before that, or a local clock that is unset,
        // before 2000 or behind the record, gives no age.
        line(match p.verified {
            Verified::Absent => "Last full check: none on record.".into(),
            Verified::ClockInvalid => {
                "Last full check: time unknown (the clock was not set).".into()
            }
            Verified::At(t) => {
                let when = tools::system::date_line((t / SECOND) as i64, zone);
                match now.filter(|n| t >= FIRST && *n >= FIRST && *n >= t) {
                    Some(n) => format!("Last full check: {when}, {} ago.", age(n - t)),
                    None => format!("Last full check: {when}, age unknown."),
                }
            }
        });
        if p.incomplete {
            line("Some evidence was lost. Read the whole file again to recheck it.".into());
        }
        for detail in self.details {
            line(match detail {
                Detail::Range {
                    offset,
                    length,
                    issue,
                } => {
                    let what = match issue {
                        Issue::Damaged => "damaged",
                        Issue::Degraded => "one copy bad, still readable",
                        Issue::Repaired => "repaired",
                    };
                    let end = offset.saturating_add(length);
                    format!("  bytes {offset} to {end}: {what}")
                }
                Detail::Candidate { snapshot } => format!(
                    "  A saved version may hold good data: {} (see kura restore {path:?} --list)",
                    sumi_recovery::hex(snapshot)
                ),
            });
        }
    }
}

#[cfg(test)]
#[path = "integrity/tests.rs"]
mod tests;
