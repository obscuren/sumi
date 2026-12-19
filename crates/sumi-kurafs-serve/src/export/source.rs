//! Where the export reads: [`Source`] (salvage reads, 6K-2), [`PoolSource`] over a Kura pool,
//! and [`select`], which walks a directory into the files of a job.

use alloc::vec;
use alloc::vec::Vec;

use sumi_kurafs::{Disk, DiskError, Error, ObjId, ObjKind, Pool, Salvage, SnapshotReader, VolId};

use super::Selected;

/// A file of the source.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct FileRef {
    pub vol: VolId,
    pub obj: ObjId,
}

/// Why the source could not read a file. Damage to its data is never one of these: a salvage
/// read answers it as unreadable ranges.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceFault {
    /// No such file (any more), or a stale view.
    NotFound,
    /// Not a regular file.
    NotFile,
    /// The file's metadata (its inode, or the tree nodes holding its items) is damaged.
    Metadata,
    /// The file is shorter than when it was selected.
    Changed,
    /// The pool stopped or its disk is gone: the job stops.
    Lost,
    /// Any other error.
    Other,
}

impl SourceFault {
    /// The fault ends the job.
    pub fn stops_job(&self) -> bool {
        matches!(self, SourceFault::Lost)
    }
}

impl From<Error> for SourceFault {
    fn from(e: Error) -> Self {
        match e {
            Error::NotFound => SourceFault::NotFound,
            Error::IsDir | Error::NotDir | Error::Invalid => SourceFault::NotFile,
            Error::Damaged(_) => SourceFault::Metadata,
            Error::Failed | Error::Disk(DiskError::Gone) => SourceFault::Lost,
            _ => SourceFault::Other,
        }
    }
}

/// Salvage reads of the files a job selected.
pub trait Source {
    /// Reads what can be read of `file` from `offset` into `buf`, as
    /// [`Pool::read_salvage`] answers: never an error for damaged data, which comes back as
    /// unreadable ranges read as zeros.
    fn read(&mut self, file: FileRef, offset: u64, buf: &mut [u8]) -> Result<Salvage, SourceFault>;
}

/// Which cut of the pool a [`PoolSource`] reads.
#[derive(Clone, Copy)]
pub enum View<'r> {
    /// The live tree: in rescue the pool is mounted read-only (K-R2), so it cannot change.
    /// Only rescue may use it: any other caller (a pool open for writing, e.g. a normal
    /// boot's `kura copy-out`) must export from a [`View::Snapshot`], or files change under
    /// the job between selection, copy and verification.
    Live,
    /// A pinned snapshot of one volume (every [`FileRef::vol`] must be that volume's).
    Snapshot(&'r SnapshotReader),
}

/// A Kura pool as the export's source. It only reads: salvage reads record no evidence, queue
/// no repair and write nothing (K-I1, 6K-2).
pub struct PoolSource<'p, 'r, D: Disk> {
    pub pool: &'p mut Pool<D>,
    pub view: View<'r>,
}

impl<D: Disk> Source for PoolSource<'_, '_, D> {
    fn read(&mut self, file: FileRef, offset: u64, buf: &mut [u8]) -> Result<Salvage, SourceFault> {
        let r = match self.view {
            View::Live => self.pool.read_salvage(file.vol, file.obj, offset, buf),
            View::Snapshot(reader) => self
                .pool
                .snapshot_read_salvage(reader, file.obj, offset, buf),
        };
        Ok(r?)
    }
}

/// Something [`select`] did not take.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skipped {
    pub path: Vec<Vec<u8>>,
    pub why: SkipReason,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkipReason {
    /// A symbolic link: not exported.
    Symlink,
    /// A directory deeper than [`MAX_DEPTH`].
    TooDeep,
    /// The directory or entry could not be read.
    Unreadable(SourceFault),
}

/// What [`select`] found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    pub files: Vec<Selected>,
    pub skipped: Vec<Skipped>,
}

/// The deepest directory [`select`] walks into, below the one it starts at.
pub const MAX_DEPTH: usize = 64;

/// Others may read a file with `mode` below directories they may all search.
fn others_read(mode: u32) -> bool {
    mode & 0o004 != 0
}

fn others_search(mode: u32) -> bool {
    mode & 0o001 != 0
}

/// Every file below directory `dir` of volume `vol` in `view`, with paths below `dir`.
/// `reachable` says whether others may reach `dir` itself (every directory above it searchable
/// by others), for [`Selected::private`]. Symlinks are skipped, and so are directories past
/// [`MAX_DEPTH`] and entries that cannot be read; a lost pool stops the walk.
pub fn select<D: Disk>(
    pool: &mut Pool<D>,
    view: View<'_>,
    vol: VolId,
    dir: ObjId,
    reachable: bool,
) -> Result<Selection, SourceFault> {
    let mut out = Selection::default();
    // (directory, its path, others may reach its entries)
    let mut stack: Vec<(ObjId, Vec<Vec<u8>>, bool)> = Vec::new();
    let top = stat(pool, view, vol, dir)?;
    stack.push((dir, Vec::new(), reachable && others_search(top.mode)));
    while let Some((d, path, open)) = stack.pop() {
        let mut start = 0u64;
        let mut entries = Vec::new();
        loop {
            let page = match view {
                View::Live => pool.read_dir(vol, d, start, crate::tree::PAGE_ENTRIES),
                View::Snapshot(r) => pool.snapshot_read_dir(r, d, start, crate::tree::PAGE_ENTRIES),
            };
            let page = match page {
                Ok(p) => p,
                Err(e) => {
                    let f = SourceFault::from(e);
                    if f.stops_job() {
                        return Err(f);
                    }
                    out.skipped.push(Skipped {
                        path: path.clone(),
                        why: SkipReason::Unreadable(f),
                    });
                    break;
                }
            };
            entries.extend(page.entries);
            match page.next {
                Some(n) => start = n,
                None => break,
            }
        }
        // Directories are pushed in reverse so the walk goes in name-cookie order.
        let mut dirs = Vec::new();
        for e in entries {
            let mut p = path.clone();
            p.push(e.name);
            match e.kind {
                ObjKind::Symlink => out.skipped.push(Skipped {
                    path: p,
                    why: SkipReason::Symlink,
                }),
                ObjKind::Dir if p.len() > MAX_DEPTH => out.skipped.push(Skipped {
                    path: p,
                    why: SkipReason::TooDeep,
                }),
                ObjKind::Dir => match stat(pool, view, vol, e.obj) {
                    Ok(s) => dirs.push((e.obj, p, open && others_search(s.mode))),
                    Err(f) if f.stops_job() => return Err(f),
                    Err(f) => out.skipped.push(Skipped {
                        path: p,
                        why: SkipReason::Unreadable(f),
                    }),
                },
                ObjKind::File => match stat(pool, view, vol, e.obj) {
                    Ok(s) => out.files.push(Selected {
                        path: p,
                        file: FileRef { vol, obj: e.obj },
                        len: s.size,
                        uid: s.uid,
                        gid: s.gid,
                        mode: s.mode,
                        mtime_ns: s.mtime_ns,
                        private: !(open && others_read(s.mode)),
                    }),
                    Err(f) if f.stops_job() => return Err(f),
                    Err(f) => out.skipped.push(Skipped {
                        path: p,
                        why: SkipReason::Unreadable(f),
                    }),
                },
            }
        }
        stack.extend(dirs.into_iter().rev());
    }
    Ok(out)
}

fn stat<D: Disk>(
    pool: &mut Pool<D>,
    view: View<'_>,
    vol: VolId,
    obj: ObjId,
) -> Result<sumi_kurafs::Stat, SourceFault> {
    let r = match view {
        View::Live => pool.stat(vol, obj),
        View::Snapshot(reader) => pool.snapshot_stat(reader, obj),
    };
    Ok(r?)
}

/// A buffer of `n` zero bytes (the reads' scratch).
pub(crate) fn scratch(n: usize) -> Vec<u8> {
    vec![0u8; n]
}
