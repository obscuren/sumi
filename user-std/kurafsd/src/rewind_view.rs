//! The recovery menu's rewind view (KuraFS 6J-7, 7B, invariants K-R5 and K-L3).
//! The private handler checks the engine result against a consumed
//! permission before calling [`list`] or [`preview_view`]. Neither formatter
//! reopens the disk. The list shows every retained root but the newest, each with every reason a
//! rewind there is refused, or previews one eligible root named by its commit and slot digest.
//! The text is the menu's; the roots let it ask for a preview. Nothing here writes, and the
//! ordinary inspection sends no confirmation. An executable review uses
//! the full text and a separately bound ticket in `rescue::actions`.
//! Only the legacy test helper returns a detailed refusal on stale input.
//! Public requests cannot reach these operations.

use sumi_kurafs::{
    ChangeCount, Maintenance, REWIND_WARNING, RewindPreview, RewindTargets, TrialEffect,
    VolumeEffect,
};
#[cfg(test)]
use sumi_kurafs::{Disk, RootId, preview_rewind, rewind_targets};
#[cfg(test)]
use sumi_proto::kura::rescue::RewindAsk;
use sumi_proto::kura::rescue::{ROOTS_MAX, RewindView, RootRef, TEXT_MAX};

/// The line a view ends with when its text was cut to fit the wire.
pub const CUT: &str = "(more not shown)";

/// Retain 6J-7's wire and formatter fixtures, including malformed asks.
#[cfg(test)]
pub fn answer<D: Disk>(disk: &mut D, ask: RewindAsk) -> RewindView {
    match ask.root {
        None => match rewind_targets(disk) {
            Ok(targets) => list(&targets),
            Err(e) => text_only(format!("The pool's earlier states cannot be listed: {e}.")),
        },
        Some(r) => {
            let root = RootId {
                commit: r.commit,
                digest: r.digest,
            };
            match preview_rewind(disk, &root) {
                Ok(p) => preview_view(&p),
                Err(e) => text_only(format!("No preview: {e}.")),
            }
        }
    }
}

/// A view with no roots.
fn text_only(text: String) -> RewindView {
    RewindView {
        roots: Vec::new(),
        text: fit(text),
    }
}

/// `text` cut at a line end to fit [`TEXT_MAX`], with [`CUT`] as its last line when cut.
pub fn fit(text: String) -> String {
    if text.len() <= TEXT_MAX {
        return text;
    }
    let room = TEXT_MAX - CUT.len() - 1;
    let mut end = room;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let end = text[..end].rfind('\n').map_or(0, |i| i + 1);
    format!("{}{CUT}", &text[..end])
}

/// The time `ns` after 1970 as `2026-12-20 09:05 UTC`; `time unknown` for zero.
pub fn utc(ns: u64) -> String {
    if ns == 0 {
        return "time unknown".into();
    }
    let secs = i64::try_from(ns / 1_000_000_000).unwrap_or(i64::MAX);
    let c = sumi_tz::Rule::UTC.calendar(secs);
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02} UTC",
        c.year, c.month, c.day, c.hour, c.minute
    )
}

/// `bytes` in uppercase hexadecimal.
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02X}")).collect()
}

/// A pool or system id as `7C42A891-0000-…` (8-4-4-4-12).
pub fn uuid(id: &[u8; 16]) -> String {
    let h = hex(id);
    format!(
        "{}-{}-{}-{}-{}",
        &h[..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..]
    )
}

/// The list: the newest root, then every other retained root, newest first, eligible or
/// with every reason it is not.
pub(crate) fn list(t: &RewindTargets) -> RewindView {
    let mut text = format!(
        "Pool {}, now at commit {} (saved {}).\n",
        uuid(&t.pool),
        t.head.commit,
        utc(t.head_time_ns)
    );
    if t.targets.is_empty() {
        text.push_str("No earlier state of the pool is kept.");
        return text_only(text);
    }
    text.push_str("Earlier states kept, newest first:");
    let mut roots = Vec::new();
    // The ring keeps fewer roots than the wire's limit; past it, the oldest are left out.
    for target in t.targets.iter().take(ROOTS_MAX) {
        let r = target.root;
        let state = if target.eligible() {
            "eligible".to_string()
        } else {
            let why: Vec<String> = target.refusals.iter().map(|w| w.to_string()).collect();
            format!("not offered: {}", why.join("; "))
        };
        text.push_str(&format!(
            "\n  commit {} ({}, root {}): {state}",
            r.commit,
            utc(target.time_ns),
            hex(&r.digest[..4])
        ));
        roots.push((
            RootRef {
                commit: r.commit,
                digest: r.digest,
            },
            target.eligible(),
        ));
    }
    RewindView {
        roots,
        text: fit(text),
    }
}

/// Format just the reviewed result. The rewind token stays in the engine's
/// result and never becomes part of the view.
pub(crate) fn preview_view(p: &RewindPreview) -> RewindView {
    text_only(preview(p))
}

/// The preview of one eligible root: what a rewind there drops and changes, then the warning.
pub(crate) fn preview(p: &RewindPreview) -> String {
    let mut out = vec![
        "Rewind preview. Nothing is changed.".to_string(),
        format!("Pool {}.", uuid(&p.pool)),
        format!(
            "Back to commit {} (saved {}), root {}.",
            p.target.commit,
            utc(p.target_time_ns),
            hex(&p.target.digest)
        ),
        format!(
            "Now at commit {} (saved {}).",
            p.head.commit,
            utc(p.head_time_ns)
        ),
    ];
    let dropped: Vec<String> = p.discarded.iter().map(|r| r.commit.to_string()).collect();
    out.push(format!(
        "Later states dropped: {} (commit {}).",
        dropped.len(),
        dropped.join(", ")
    ));
    if p.volumes.is_empty() {
        out.push("No volume changes.".into());
    } else {
        out.push("Volumes that change:".into());
        for v in &p.volumes {
            let effect = match v.effect {
                VolumeEffect::Reverts => "goes back",
                VolumeEffect::Removed => "is removed (made since)",
                VolumeEffect::Restored => "comes back (removed since)",
            };
            let settings = if v.settings { ", settings change" } else { "" };
            let count = match v.objects {
                ChangeCount::Known(1) => "1 file or folder differs".into(),
                ChangeCount::Known(n) => format!("{n} files and folders differ"),
                ChangeCount::Unknown => "how many files differ is not known".into(),
            };
            out.push(format!("  {}: {effect}{settings}, {count}", v.name));
        }
    }
    out.push(if p.accounts.is_empty() {
        "No home folder changes.".into()
    } else {
        format!("Home folders that change: {}.", p.accounts.join(", "))
    });
    out.push(
        if p.credentials {
            // The volume also contains login history. It can change
            // even when all four settled account files are identical.
            "Account service data changes. This can include login history."
        } else {
            "Account records do not change."
        }
        .into(),
    );
    out.push(format!(
        "Snapshots lost: {}. Snapshots back: {}.",
        p.snapshots_lost, p.snapshots_restored
    ));
    out.push(match p.trial {
        TrialEffect::Unchanged => "The trial system does not change.".into(),
        TrialEffect::Disarmed(t) => format!(
            "The trial armed for the next start ({}) is disarmed.",
            uuid(&t)
        ),
        TrialEffect::Cleared(t) => format!("The started trial ({}) is cleared.", uuid(&t)),
    });
    let work: Vec<&str> = p
        .maintenance
        .iter()
        .map(|m| match m {
            Maintenance::Scrub => "scrub progress",
            Maintenance::Conversion => "copy conversions",
            Maintenance::Findings => "integrity findings",
            Maintenance::Work => "unfinished history work",
        })
        .collect();
    out.push(if work.is_empty() {
        "No maintenance record goes back.".into()
    } else {
        format!("Maintenance records that go back: {}.", work.join(", "))
    });
    out.push(REWIND_WARNING.into());
    out.join("\n")
}

#[cfg(test)]
mod tests;
