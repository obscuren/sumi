//! Where the export reads: [`Source`] (salvage reads, 6K-2), [`PoolSource`] over a Kura pool,
//! and [`select`], which walks a directory into the files of a job ([`select_public`]: only
//! what everyone may read, for the recovery console, 6K-6a). A separate
//! [`Selection::for_owner`] follows one authenticated person's live home.

use alloc::vec;
use alloc::vec::Vec;

use sumi_kurafs::{
    Disk, DiskError, Error, Guid, Mode, ObjId, ObjKind, Pool, ROOT_OBJ, Salvage, SnapshotReader,
    Stat, VolId, VolumeKind,
};
use sumi_ramfs::{Who, check_mode, want};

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
    /// A rescue walk exceeded its entry or path budget. Reject the
    /// whole selection and ask the user to select a smaller subtree.
    SelectionTooLarge,
    /// A single file exceeded the bounded salvage map. No incomplete
    /// damage report may be published or accepted on a later run.
    DamageMapTooLarge,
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
    /// Only rescue may use it: a caller with a pool open for writing
    /// must export from a [`View::Snapshot`], or files change under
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
    /// Outside the selected scope, including a directory the caller may
    /// not both list and search. Never traverse it or disclose its name.
    Private,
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

/// Public rescue rights (K-R4, K-R5) intersected with the opener's own rights
/// (F1). Browsing and the recursive selection must agree even when the opener
/// owns an entry or belongs to its group. Neither class implies the other.
#[derive(Clone, Copy)]
pub struct PublicAccess<'a> {
    // Only the identity-independent select_public API omits the opener.
    opener: Option<&'a Who>,
}

impl<'a> PublicAccess<'a> {
    /// Use the identity held by the connection, including supplementary groups.
    pub fn new(opener: &'a Who) -> Self {
        Self {
            opener: Some(opener),
        }
    }

    fn allows(self, s: &Stat, want: u16) -> bool {
        let mode = crate::tree::mode_bits(s.mode);
        mode & want == want
            && self
                .opener
                .is_none_or(|who| check_mode(who.uid, &who.groups, s.uid, s.gid, mode, want))
    }

    /// A named child may be sought without listing its parent. Inspect the
    /// engine kind here because the wire represents symlinks as files.
    pub fn search(self, s: &Stat) -> bool {
        s.kind == ObjKind::Dir && self.allows(s, want::SEARCH)
    }

    /// A directory must be both readable and searchable to enumerate it.
    pub fn list(self, s: &Stat) -> bool {
        s.kind == ObjKind::Dir && self.allows(s, want::READ | want::SEARCH)
    }

    /// Only readable regular files may be opened or selected. Set-id and
    /// sticky bits grant no read rights and do not change the stored mode.
    pub fn read(self, s: &Stat) -> bool {
        s.kind == ObjKind::File && self.allows(s, want::READ)
    }

    /// K9 excludes service storage even if the volume's mode is public or
    /// only one of its name and kind identifies it as service storage.
    pub fn volume<D: Disk>(pool: &mut Pool<D>, vol: VolId) -> Result<bool, Error> {
        Ok(pool.volumes()?.iter().any(|v| {
            v.id == vol
                && v.kind != VolumeKind::Service
                && !v.name.starts_with(crate::STORAGE_PREFIX)
        }))
    }

    /// Walk a directory as in [`select_public`], also enforcing F1 at each
    /// entry. The caller must prove `reachable` for *both* sets of rights in
    /// the same immutable view. Unknown ancestry must pass `false`.
    pub fn select<D: Disk>(
        self,
        pool: &mut Pool<D>,
        view: View<'_>,
        vol: VolId,
        dir: ObjId,
        reachable: bool,
    ) -> Result<Selection, SourceFault> {
        if !reachable
            || !Self::volume(pool, vol)?
            || matches!(view, View::Snapshot(r) if r.id().volume != vol)
        {
            return Ok(private_folder());
        }
        walk(pool, view, vol, dir, reachable, Scope::Public(self))
    }
}

/// Keep public and personal traversal separate all the way down. In
/// particular a world-readable file owned by a different user cannot
/// enter a personal job, even when its parent is public.
#[derive(Clone, Copy)]
enum Scope<'a> {
    Unrestricted,
    Public(PublicAccess<'a>),
    Personal(u32),
}

impl Scope<'_> {
    fn allows(self, s: &Stat, kind: ObjKind, want: u16) -> bool {
        match self {
            Self::Unrestricted => true,
            Self::Public(access) => s.kind == kind && access.allows(s, want),
            // F1 always uses the owner bits for one's own object. Group
            // membership can neither add nor revoke any of those bits.
            Self::Personal(uid) => {
                s.kind == kind
                    && s.uid == uid
                    && check_mode(uid, &[], s.uid, s.gid, crate::tree::mode_bits(s.mode), want)
            }
        }
    }
}

impl Selection {
    /// Resolve a current home without opening the installed namespace.
    /// The caller must have a fresh verifier decision for this login and
    /// uid at this root. An ambiguous identity, unfinished home removal
    /// or change of ownership refuses access, including on an old plan.
    pub fn owner_home<D: Disk>(
        pool: &mut Pool<D>,
        login: &str,
        uid: u32,
    ) -> Result<Guid, SourceFault> {
        if pool.mode() != Mode::ReadOnly
            || sumi_accounts::system_account(uid)
            || !sumi_accounts::files::valid_name(login)
        {
            return Err(SourceFault::NotFound);
        }
        let volumes = pool.volumes()?;
        let mut matches = volumes
            .iter()
            .filter(|v| v.name.strip_prefix("home/") == Some(login));
        let home = matches.next().ok_or(SourceFault::NotFound)?;
        if matches.next().is_some()
            || home.kind != VolumeKind::File
            || home.uuid == [0; 16]
            || volumes
                .iter()
                .any(|v| v.id != home.id && v.uuid == home.uuid)
            || pool
                .pending_homes()?
                .iter()
                .any(|p| p.uid == uid || p.volume == home.id)
            || !Scope::Personal(uid).allows(
                &pool.stat(home.id, ROOT_OBJ)?,
                ObjKind::Dir,
                want::SEARCH,
            )
        {
            return Err(SourceFault::NotFound);
        }
        Ok(home.uuid)
    }

    /// Choose a live file or subtree under the verified owner's allowed
    /// home. An empty path selects that home. Use this same selection on
    /// the independently reopened worker source before copying. Validate
    /// the complete root and installation separately at both call sites.
    ///
    /// Paths are relative to the selected directory. A single file uses
    /// its basename. Every file counts as private, even with public mode
    /// bits. Skip reasons remain available without inaccessible names.
    /// As for public rescue, the walk refuses more than 8,192 entries
    /// or 1 MiB of cumulative charged path components.
    pub fn for_owner<D: Disk>(
        pool: &mut Pool<D>,
        login: &str,
        uid: u32,
        home: Guid,
        path: &str,
    ) -> Result<(FileRef, Self), SourceFault> {
        if Self::owner_home(pool, login, uid)? != home {
            return Err(SourceFault::NotFound);
        }
        let vol = pool
            .volume(&alloc::format!("home/{login}"))?
            .ok_or(SourceFault::NotFound)?;
        let scope = Scope::Personal(uid);
        let mut obj = ROOT_OBJ;
        if !path.is_empty() {
            for (depth, part) in path.split('/').enumerate() {
                if depth >= MAX_DEPTH
                    || matches!(part, "" | "." | ".." | ".versions")
                    || part.chars().any(char::is_control)
                    || !scope.allows(&pool.stat(vol, obj)?, ObjKind::Dir, want::SEARCH)
                {
                    return Err(SourceFault::NotFound);
                }
                // lookup returns the object itself, never a link target.
                obj = pool
                    .lookup(vol, obj, part.as_bytes())?
                    .ok_or(SourceFault::NotFound)?;
            }
        }
        let top = FileRef { vol, obj };
        let s = pool.stat(vol, obj)?;
        if scope.allows(&s, ObjKind::File, want::READ) {
            let name = path.rsplit('/').next().ok_or(SourceFault::NotFound)?;
            let file = selected(top, vec![name.as_bytes().to_vec()], s, true);
            return Ok((
                top,
                Self {
                    files: vec![file],
                    skipped: Vec::new(),
                },
            ));
        }
        if !scope.allows(&s, ObjKind::Dir, want::READ | want::SEARCH) {
            return Err(SourceFault::NotFound);
        }
        let mut selection = walk(pool, View::Live, vol, obj, false, scope)?;
        for skipped in &mut selection.skipped {
            skipped.path.clear();
        }
        Ok((top, selection))
    }
}

fn selected(file: FileRef, path: Vec<Vec<u8>>, s: Stat, private: bool) -> Selected {
    Selected {
        path,
        file,
        len: s.size,
        uid: s.uid,
        gid: s.gid,
        mode: s.mode,
        mtime_ns: s.mtime_ns,
        private,
    }
}

fn private_folder() -> Selection {
    let mut out = Selection::default();
    out.skipped.push(Skipped {
        path: Vec::new(),
        why: SkipReason::Private,
    });
    out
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
    walk(pool, view, vol, dir, reachable, Scope::Unrestricted)
}

/// [`select`] of only what is open to everyone (KuraFS 6K-6a, for the recovery console,
/// whose passwordless access reads only that: owner ruling 20, invariants K-R5 and K-E3):
/// a directory is listed only when others may list and search it (`o+rx`), and a file taken
/// only when others may read it (`o+r`); what is left out is [`SkipReason::Private`], named
/// internally for accounting. Never disclose those names on the public console.
/// `reachable` must prove search by others on every ancestor in this view.
/// If false, or if `dir` is not `o+rx` or belongs to service storage, nothing
/// is listed and `dir` is skipped as private. Every file taken has [`Selected::private`]
/// false. A server with a stamped connection must use [`PublicAccess::select`]
/// to preserve its opener's mode restrictions as well.
pub fn select_public<D: Disk>(
    pool: &mut Pool<D>,
    view: View<'_>,
    vol: VolId,
    dir: ObjId,
    reachable: bool,
) -> Result<Selection, SourceFault> {
    PublicAccess { opener: None }.select(pool, view, vol, dir, reachable)
}

// Count visited entries, including skips, before collecting directory
// pages. Charge the full path of each entry because nested directories
// clone all ancestor names. The per-component charge includes a Vec
// header plus space for spare slots. This is a work bound, not a byte
// measurement of the allocator. A failed walk never returns a prefix.
struct Budget {
    entries: usize,
    paths: usize,
}

impl Budget {
    // Account for a name's Vec header and spare capacity in the path.
    const COMPONENT: usize = 2 * core::mem::size_of::<Vec<u8>>();

    fn visit(&mut self, parent: usize, name: usize) -> Result<(), SourceFault> {
        self.entries = self
            .entries
            .checked_sub(1)
            .ok_or(SourceFault::SelectionTooLarge)?;
        self.paths = self
            .paths
            .checked_sub(parent.saturating_add(name).saturating_add(Self::COMPONENT))
            .ok_or(SourceFault::SelectionTooLarge)?;
        Ok(())
    }
}

fn walk<D: Disk>(
    pool: &mut Pool<D>,
    view: View<'_>,
    vol: VolId,
    dir: ObjId,
    reachable: bool,
    scope: Scope<'_>,
) -> Result<Selection, SourceFault> {
    let mut out = Selection::default();
    let mut budget = Budget {
        entries: 8192,
        paths: 1 << 20,
    };
    // (directory, its path, others may reach its entries)
    let mut stack: Vec<(ObjId, Vec<Vec<u8>>, bool)> = Vec::new();
    let top = stat(pool, view, vol, dir)?;
    if !scope.allows(&top, ObjKind::Dir, want::READ | want::SEARCH) {
        return Ok(private_folder());
    }
    stack.push((dir, Vec::new(), reachable && others_search(top.mode)));
    while let Some((d, path, open)) = stack.pop() {
        let parent = path.iter().map(|name| name.len() + Budget::COMPONENT).sum();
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
            if !matches!(scope, Scope::Unrestricted) {
                for e in &page.entries {
                    budget.visit(parent, e.name.len())?;
                }
            }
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
            if !matches!(scope, Scope::Unrestricted)
                && p.last().is_some_and(|part| part == b".versions")
            {
                out.skipped.push(Skipped {
                    path: p,
                    why: SkipReason::Private,
                });
                continue;
            }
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
                    Ok(s) if !scope.allows(&s, ObjKind::Dir, want::READ | want::SEARCH) => {
                        out.skipped.push(Skipped {
                            path: p,
                            why: SkipReason::Private,
                        })
                    }
                    Ok(s) => dirs.push((e.obj, p, open && others_search(s.mode))),
                    Err(f) if f.stops_job() => return Err(f),
                    Err(f) => out.skipped.push(Skipped {
                        path: p,
                        why: SkipReason::Unreadable(f),
                    }),
                },
                ObjKind::File => match stat(pool, view, vol, e.obj) {
                    Ok(s) if !scope.allows(&s, ObjKind::File, want::READ) => {
                        out.skipped.push(Skipped {
                            path: p,
                            why: SkipReason::Private,
                        })
                    }
                    Ok(s) => out.files.push(selected(
                        FileRef { vol, obj: e.obj },
                        p,
                        s,
                        !(open && others_read(s.mode)),
                    )),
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
