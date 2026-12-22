//! Recovery resume (7C, D06). A stable job ID locates the record.
//! Neither that ID nor the checksums in an untrusted destination prove
//! whose data it contains. Repeat the source comparison before credit.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;
use blake3::Hasher;
use sumi_kurafs::RootId;

use super::damage::{Damage, show_path};
use super::names::{DAMAGE_SUFFIX, Limit, Own, PARTIAL_SUFFIX, numbered, split_ext};
use super::plan::soft;
use super::record::{self, Entry};
use super::{
    Collisions, DEFAULT_CHUNK, Destination, FileOwner, FileRef, Identity, Job, Selected, Source,
    Stop,
};

/// Version 2 ID for one authorized selection. Assign this to [`Job::id`]
/// after constructing the job from the pinned root. The root,
/// owner UID in [`Job::account`], home UUID (None for public files),
/// objects and destination must all come from the service. No credential
/// or permission survives a session.
///
/// Use `None` for `fresh` to look for an earlier identical export.
/// A fresh export supplies a new attempt nonce, in a distinct namespace.
/// Neither the wall clock nor the live driver's generation participates.
/// Reauthorize and readmit the destination on every run.
///
/// The first 16 digest bytes become the record's job field. Scalars are
/// little-endian. Every variable sequence has a u64 length or item count.
/// Optional UUIDs have a presence byte. File order is significant as it
/// determines which collision gets the original name.
pub fn resume_id(
    job: &Job,
    dir: FileRef,
    root: RootId,
    installation: [u8; 16],
    home: Option<[u8; 16]>,
    destination: &Identity,
    fresh: Option<[u8; 16]>,
) -> [u8; 16] {
    let mut h = Hasher::new_derive_key("org.sumi.kurafs.export.job.v2");
    h.update(&job.source.pool);
    h.update(&installation);
    h.update(&root.commit.to_le_bytes());
    h.update(&root.digest);
    h.update(&job.account.to_le_bytes());
    h.update(&[u8::from(home.is_some())]);
    if let Some(uuid) = home {
        h.update(&uuid);
    }
    h.update(&dir.vol.0.to_le_bytes());
    h.update(&dir.obj.0.to_le_bytes());
    h.update(&(job.files.len() as u64).to_le_bytes());
    for f in &job.files {
        h.update(&(f.path.len() as u64).to_le_bytes());
        for component in &f.path {
            h.update(&(component.len() as u64).to_le_bytes());
            h.update(component);
        }
        h.update(&f.file.vol.0.to_le_bytes());
        h.update(&f.file.obj.0.to_le_bytes());
        h.update(&f.len.to_le_bytes());
        h.update(&f.uid.to_le_bytes());
        h.update(&f.gid.to_le_bytes());
        h.update(&f.mode.to_le_bytes());
        h.update(&f.mtime_ns.to_le_bytes());
        h.update(&[u8::from(f.private)]);
    }
    let opts = job.options;
    h.update(&[
        u8::from(opts.best_effort),
        u8::from(opts.collisions == Collisions::Skip),
    ]);
    h.update(&(opts.batch_files as u64).to_le_bytes());
    h.update(&opts.batch_bytes.to_le_bytes());
    h.update(&(opts.chunk as u64).to_le_bytes());
    h.update(&destination.stable);
    h.update(&(job.target.len() as u64).to_le_bytes());
    for name in &job.target {
        h.update(&(name.len() as u64).to_le_bytes());
        h.update(name.as_bytes());
    }
    h.update(&[u8::from(fresh.is_some())]);
    if let Some(nonce) = fresh {
        h.update(&nonce);
    }
    let mut id = [0; 16];
    id.copy_from_slice(&h.finalize().as_bytes()[..16]);
    id
}

/// A kept entry's directory is reused for other source files below
/// it. Accept only the mapped name, including the job-folder escape,
/// or a collision number the planner could have chosen. Read the number
/// from the candidate to avoid trying 99,999 possibilities per name.
fn mapped<D: Destination>(dest: &D, own: &Own, top: bool, raw: &[u8], name: &str) -> bool {
    let (mut original, _) = dest.map_name(raw);
    if top && own.reserved(&original) {
        original.insert(0, '_');
    }
    if original == name {
        return true;
    }
    let (_, ext) = split_ext(&original);
    let n = name
        .strip_suffix(ext)
        .and_then(|s| s.strip_suffix(')'))
        .and_then(|s| s.rsplit_once(" ("))
        .and_then(|(_, n)| n.parse::<u32>().ok());
    n.is_some_and(|n| {
        (2..=99_999).contains(&n)
            && numbered(dest, &original, n, Limit::of(&dest.fidelity())).as_deref() == Some(name)
    })
}

/// An index over the *current* selection, not the list supplied by the
/// disk. Reject an unknown or duplicate source entry before trying to
/// resolve any of its destination paths. A single destination name cannot
/// earn credit twice, even if the two files have identical contents.
pub(super) fn selected<'a, D: Destination>(
    dest: &D,
    own: &Own,
    files: &'a [Selected],
    entries: &[Entry],
) -> Option<Vec<&'a Selected>> {
    let mut by_path: BTreeMap<_, _> = files.iter().map(|f| (&f.path, f)).collect();
    if by_path.len() != files.len() {
        return None;
    }
    let mut seen = BTreeSet::new();
    let mut selected = Vec::new();
    for entry in entries {
        let file = by_path.remove(&entry.source)?;
        let (last, parents) = file.path.split_last()?;
        if entry.dir.len() != parents.len()
            || !parents
                .iter()
                .zip(&entry.dir)
                .enumerate()
                .all(|(i, (raw, name))| mapped(dest, own, i == 0, raw, name))
        {
            return None;
        }
        if let Some((report, _)) = &entry.report {
            let base = entry.file.name.strip_suffix(PARTIAL_SUFFIX)?;
            if base.is_empty() || report.name.strip_suffix(DAMAGE_SUFFIX)? != base {
                return None;
            }
        } else if !mapped(dest, own, parents.is_empty(), last, &entry.file.name) {
            return None;
        }
        let artifacts = core::iter::once(&entry.file).chain(entry.report.as_ref().map(|(r, _)| r));
        for a in artifacts {
            let path: Vec<_> = entry
                .dir
                .iter()
                .chain(core::iter::once(&a.name))
                .map(|s| dest.fold(s))
                .collect();
            if !seen.insert(path) {
                return None;
            }
        }
        selected.push(file);
    }
    Some(selected)
}

/// Re-read by authorized object only. A hole and a substituted unreadable
/// range can contain exactly the same bytes. Compare damage separately
/// and regenerate a partial pair's report from the current salvage maps.
pub(super) fn same_source(
    src: &mut dyn Source,
    file: &Selected,
    e: &Entry,
    job: &Job,
) -> Result<bool, Stop> {
    if e.file.len != file.len || (e.report.is_some() && !job.options.best_effort) {
        return Ok(false);
    }
    let mut h = record::hasher();
    let mut damage = Damage::default();
    let chunk = job.options.chunk.clamp(1, DEFAULT_CHUNK);
    let mut buf = super::source::scratch(chunk);
    let mut off = 0;
    while off < file.len {
        let n = (file.len - off).min(chunk as u64) as usize;
        let Some(bytes) = buf.get_mut(..n) else {
            return Ok(false);
        };
        let read = match src.read(file.file, off, bytes) {
            Ok(s) if s.len == n => s,
            Err(f) if f.stops_job() => return Err(Stop::SourceLost(f)),
            _ => return Ok(false),
        };
        // An incomplete map cannot authenticate a previous pair.
        if damage.add(&read, true).is_err() {
            return Ok(false);
        }
        if damage.damaged() && e.report.is_none() {
            return Ok(false);
        }
        h.update(bytes);
        off += n as u64;
    }
    if h.finalize().as_bytes() != &e.file.hash {
        return Ok(false);
    }
    let Some((report, summary)) = &e.report else {
        return Ok(true);
    };
    if !damage.damaged() || damage.summary(file.len) != *summary {
        return Ok(false);
    }
    let text = damage.text(&show_path(&file.path), &e.file.name, file.len);
    let mut hash = record::hasher();
    hash.update(text.as_bytes());
    Ok(text.len() as u64 == report.len && hash.finalize().as_bytes() == &report.hash)
}

/// Recheck attributes from the authorized selection. A damage report
/// has the run's time, which varies on restart. The partial copy has
/// the source's time, and neither artifact may retain set-id.
pub(super) fn attributes<D: Destination>(
    dest: &mut D,
    dir: D::Dir,
    file: &Selected,
    e: &Entry,
) -> Result<bool, Stop> {
    let owner = FileOwner {
        uid: file.uid,
        gid: file.gid,
        mode: file.mode & if e.report.is_some() { 0o1777 } else { 0o7777 },
    };
    if soft(dest.matches_file(dir, &e.file.name, owner, Some(file.mtime_ns)))? != Some(true) {
        return Ok(false);
    }
    if let Some((report, _)) = &e.report {
        let owner = FileOwner {
            mode: owner.mode & 0o666,
            ..owner
        };
        return Ok(soft(dest.matches_file(dir, &report.name, owner, None))? == Some(true));
    }
    Ok(true)
}
