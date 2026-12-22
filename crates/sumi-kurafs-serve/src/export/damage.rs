//! What a file's salvage reads found, gathered over the whole file, and the `.damage.txt`
//! report written beside a `.partial` file.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::ops::Range;

use super::SourceFault;
use sumi_kurafs::{DamageKind, DamagedUnit, Salvage};

/// The recovery service holds only one file's map. Count merged
/// intervals and distinct damaged extents together. Each detail also
/// produces at most one fixed-format line in the companion report.
const RECOVERY_DETAILS: usize = 8192;

/// Byte counts of a damaged file, for the outcome report.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DamageSummary {
    /// The file's length.
    pub len: u64,
    /// Bytes no copy verified, written as zeros in a partial file.
    pub unreadable: u64,
    /// Bytes no extent holds (sparse): zeros by the format, not damage.
    pub holes: u64,
}

/// The ranges of one file, merged across its reads.
#[derive(Clone, Debug, Default)]
pub(crate) struct Damage {
    verified: Vec<Range<u64>>,
    unreadable: Vec<Range<u64>>,
    holes: Vec<Range<u64>>,
    units: Vec<DamagedUnit>,
}

/// Appends `r` to sorted, merged `v` (reads come in file order).
fn push(v: &mut Vec<Range<u64>>, r: &Range<u64>, room: &mut usize) -> Result<(), SourceFault> {
    if r.start >= r.end {
        return Ok(());
    }
    if let Some(last) = v.last_mut()
        && last.end >= r.start
    {
        last.end = last.end.max(r.end);
        return Ok(());
    }
    *room = room.checked_sub(1).ok_or(SourceFault::DamageMapTooLarge)?;
    v.push(r.clone());
    Ok(())
}

fn total(v: &[Range<u64>]) -> u64 {
    v.iter().map(|r| r.end - r.start).sum()
}

impl Damage {
    /// Charge only newly retained details, so splitting the same span
    /// across reads cannot exhaust the budget. The caller discards the
    /// map and the unpublished file together on failure.
    pub(crate) fn add(&mut self, s: &Salvage, recovery: bool) -> Result<(), SourceFault> {
        let used =
            self.verified.len() + self.unreadable.len() + self.holes.len() + self.units.len();
        let limit = if recovery {
            RECOVERY_DETAILS
        } else {
            usize::MAX
        };
        let mut room = limit.saturating_sub(used);
        for r in &s.verified {
            push(&mut self.verified, r, &mut room)?;
        }
        for r in &s.unreadable {
            push(&mut self.unreadable, r, &mut room)?;
        }
        for r in &s.holes {
            push(&mut self.holes, r, &mut room)?;
        }
        for u in &s.damaged {
            if !self.units.iter().any(|k| k.extent == u.extent) {
                room = room.checked_sub(1).ok_or(SourceFault::DamageMapTooLarge)?;
                self.units.push(u.clone());
            }
        }
        Ok(())
    }

    /// Some byte could not be read.
    pub(crate) fn damaged(&self) -> bool {
        !self.unreadable.is_empty()
    }

    pub(crate) fn summary(&self, len: u64) -> DamageSummary {
        DamageSummary {
            len,
            unreadable: total(&self.unreadable),
            holes: total(&self.holes),
        }
    }

    /// The `.damage.txt` report (recovery spec: original length, verified and unreadable
    /// intervals, substitutions and reason; zero-filled missing ranges labelled apart from
    /// sparse holes; a whole unverifiable extent marked whole).
    pub(crate) fn text(&self, source: &str, partial: &str, len: u64) -> String {
        let mut s = String::new();
        s.push_str("Sumi recovery: damage report for a partial file\r\n\r\n");
        s.push_str(&format!("Source file:      {source}\r\n"));
        s.push_str(&format!("Partial copy:     {partial}\r\n"));
        s.push_str(&format!("Original length:  {len} bytes\r\n"));
        s.push_str(&format!(
            "Partial length:   {len} bytes (every byte at its original offset)\r\n"
        ));
        s.push_str(&format!(
            "Unreadable:       {} bytes, written as zeros\r\n",
            total(&self.unreadable)
        ));
        s.push_str(&format!(
            "Holes:            {} bytes (sparse in the source: zeros by design, not damage)\r\n\r\n",
            total(&self.holes)
        ));
        s.push_str(
            "Reason: no copy of the unreadable ranges verified against the pool's checksums, \
             so their bytes are not in the partial copy. Ranges are byte offsets, start \
             inclusive and end exclusive.\r\n\r\n",
        );
        section(&mut s, "Verified ranges (copied as read)", &self.verified);
        section(
            &mut s,
            "Unreadable ranges (substituted: zeros in the partial copy)",
            &self.unreadable,
        );
        section(&mut s, "Holes (zeros in the source too)", &self.holes);
        s.push_str("Damaged units (each verified as one; no part of one is trusted):\r\n");
        if self.units.is_empty() {
            s.push_str("  none\r\n");
        }
        for u in &self.units {
            let what = match u.what {
                DamageKind::Checksum => "checksum mismatch",
                DamageKind::Unreadable => "every copy unreadable",
                DamageKind::Decode | DamageKind::Tree => "bad extent record",
            };
            let whole = if u.whole_extent {
                ", one checksum covers the whole extent"
            } else {
                ""
            };
            s.push_str(&format!(
                "  {}-{} ({what}{whole})\r\n",
                u.extent.start, u.extent.end
            ));
        }
        s
    }
}

fn section(s: &mut String, title: &str, v: &[Range<u64>]) {
    s.push_str(title);
    s.push_str(":\r\n");
    if v.is_empty() {
        s.push_str("  none\r\n");
    }
    for r in v {
        s.push_str(&format!("  {}-{}\r\n", r.start, r.end));
    }
    s.push_str("\r\n");
}

/// A source path for people: components joined by `/`, bytes that are not UTF-8 escaped.
pub(crate) fn show_path(path: &[Vec<u8>]) -> String {
    let mut s = String::new();
    for c in path {
        s.push('/');
        for chunk in c.utf8_chunks() {
            s.push_str(chunk.valid());
            for b in chunk.invalid() {
                s.push_str(&format!("\\x{b:02x}"));
            }
        }
    }
    s
}
