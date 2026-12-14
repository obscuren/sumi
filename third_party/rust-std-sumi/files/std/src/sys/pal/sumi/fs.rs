//! `std::fs` (plan 7b Task 6; the write side plan 7d Task 3, for `ramfsd`'s `/tmp` and
//! `/home`): files and directories through the namespace (`ns.rs`): a path is resolved against
//! the working directory and opened from the root of the process's view; a file connection
//! speaks the file protocol (`Stat`, `Read`, `Write`, `SetSize`, `Sync`), a directory
//! connection `ReadDir`, `Stat` and the directory changes (`Mkdir`, `Unlink`, `Rename`,
//! `SetMode`).
//!
//! - **Opening.** `OpenOptions` become the `Open` flags (`WRITE` for write or append, `CREATE`,
//!   `CREATE | EXCLUSIVE` for create-new, `TRUNCATE`), refused first as Unix refuses them: no
//!   access mode, or create or truncate without write, or append with truncate, is
//!   `InvalidInput`. The server decides the rest (who may, what is there). A `File` keeps its
//!   offset; reads and writes go at it, at most 32 KiB a request, one at a time (its lock).
//!   **Append is emulated here** (the protocol has no append): each write asks the file's size
//!   (`Stat`) and writes there, so two programs appending at once may overwrite each other.
//! - **Metadata** (`stat`) opens the path and asks the node (`Stat`): the size, the owner, the
//!   group, the mode and the time of the last change. A server without owners or times
//!   (`/boot`) gives zeros; a directory whose server does not answer `Stat` (the namespace
//!   service's) is given zeros too. No links.
//! - **Directory changes** (`create_dir`, `remove_file`, `remove_dir`, `set_permissions`) open
//!   the directory that holds the path and name the last component; `rename` opens the
//!   deepest directory holding both paths, so both must be on one server: across servers (a
//!   directory of the namespace service's, which answers `UNSUPPORTED`, or two volumes of one
//!   server, which answer `CROSS_DEVICE`) it is `CrossesDevices`, as across mounts on Unix. `remove_file` of a directory is
//!   `IsADirectory`, `remove_dir` of a file `NotADirectory`. New directories are `0o755` unless
//!   `DirBuilderExt::mode` says otherwise; new files `0o644` unless `OpenOptionsExt::mode` says otherwise (sent with the open). No umask.
//! - `read_dir` reads the whole listing when it opens the directory (a page of at most 8 KiB
//!   per `ReadDir`).
//! - `canonicalize` is the lexical resolution (`sumi_proto::path::join_normalised`): Sumi has no
//!   links, so it names the same node.
//! - **Times** (phase 7.6). `File::set_times` sends the modification time it is given
//!   (`SetTimes`, nanoseconds since 1970); access times are not kept, so they are dropped, and
//!   `FileTimes` without a modification time sends nothing. `std::os::sumi::fs::FileExt::
//!   set_modified_now` asks for the server's time now (`SET_TIMES_NOW`, Linux's `UTIME_NOW`).
//!   The server decides who may (a file's owner any time; a writer that is not the owner only
//!   "now"), so neither is refused here for a connection opened without `WRITE`. A server
//!   that keeps no times answers `Unsupported` (`/tmp` until phase 7.6 Task 6). The path forms
//!   (`std::fs::set_times`) are still `Unsupported`.

use sumi_proto::dir::{CREATE, EXCLUSIVE, Mkdir, Rename, SetMode, TRUNCATE, Unlink, WRITE};
use sumi_proto::file::{SET_TIMES_NOW, StatReply};
use sumi_proto::{MODE_BITS, kind};

use crate::ffi::OsString;
use crate::fmt;
use crate::fs::TryLockError;
use crate::io::{self, BorrowedCursor, IoSlice, IoSliceMut, SeekFrom, Write as _};
use crate::os::sumi::ffi::{OsStrExt, OsStringExt};
use crate::path::{Path, PathBuf};
use crate::sync::{Arc, Mutex, PoisonError};
pub use crate::sys::fs::common::{Dir, ExtraHomeDirs, ExtraMediaDirs, exists, remove_dir_all};
use crate::sys::pal::handle::OwnedHandle;
use crate::sys::pal::ns;
use crate::sys::time::{SystemTime, UNIX_EPOCH};
use crate::sys::{AsInner, FromInner, unsupported};
use crate::time::Duration;

/// The mode of a directory `create_dir` makes (Unix's `0o777` less the usual umask `0o022`).
const DIR_MODE: u16 = 0o755;

/// An open file (or directory, or service) connection.
pub struct File {
    conn: OwnedHandle,
    /// The node's kind (`sumi_proto::kind`).
    kind: u32,
    /// The path it was opened by, resolved (for `set_permissions`).
    path: Option<String>,
    /// Opened with `WRITE`.
    writable: bool,
    /// Every write goes at the end (emulated: see the module docs).
    append: bool,
    /// The offset of the next read or write, and the buffers requests and replies use (made
    /// on first use). Requests on the connection are made under this lock, one at a time.
    state: Mutex<FileState>,
}

struct FileState {
    offset: u64,
    scratch: Vec<u8>,
    write_scratch: Vec<u8>,
}

#[derive(Clone)]
pub struct FileAttr {
    size: u64,
    kind: u32,
    uid: u32,
    gid: u32,
    mode: u16,
    mtime_ns: u64,
}

pub struct ReadDir {
    /// The directory's path as the program gave it (`DirEntry::path` joins to it).
    dir: Arc<PathBuf>,
    entries: crate::vec::IntoIter<(Vec<u8>, u32)>,
}

pub struct DirEntry {
    dir: Arc<PathBuf>,
    name: Vec<u8>,
    kind: u32,
}

#[derive(Clone, Debug)]
pub struct OpenOptions {
    pub(super) nofollow: bool,
    read: bool,
    write: bool,
    append: bool,
    truncate: bool,
    create: bool,
    create_new: bool,
    /// The mode of a file `create` makes (`OpenOptionsExt::mode`).
    mode: u32,
}

/// What `File::set_times` sets: the modification time, if one was given. Sumi keeps no access
/// times, so `set_accessed` keeps nothing.
#[derive(Copy, Clone, Debug, Default)]
pub struct FileTimes {
    modified: Option<SystemTime>,
}

/// A node's mode: `rwx` for the owner, the group and others, and the sticky bit
/// (`sumi_proto::MODE_BITS`).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct FilePermissions {
    mode: u16,
}

/// A node's kind (`sumi_proto::kind`).
#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug)]
pub struct FileType(u32);

#[derive(Debug)]
pub struct DirBuilder {
    mode: u16,
}

impl FileAttr {
    /// The attributes of a node of `kind` from its `Stat` reply (`None`: zeros).
    fn new(kind: u32, stat: Option<StatReply>) -> FileAttr {
        let s = stat.unwrap_or_default();
        FileAttr {
            size: s.size,
            kind,
            uid: s.uid,
            gid: s.gid,
            mode: s.mode,
            mtime_ns: s.mtime_ns,
        }
    }

    pub fn size(&self) -> u64 {
        self.size
    }

    pub fn perm(&self) -> FilePermissions {
        FilePermissions { mode: self.mode }
    }

    pub fn file_type(&self) -> FileType {
        FileType(self.kind)
    }

    /// The time of the last change, if the server keeps one.
    pub fn modified(&self) -> io::Result<SystemTime> {
        if self.mtime_ns == 0 {
            return unsupported();
        }
        UNIX_EPOCH
            .checked_add_duration(&Duration::from_nanos(self.mtime_ns))
            .ok_or(io::const_error!(
                io::ErrorKind::InvalidData,
                "a time past the end"
            ))
    }

    pub fn accessed(&self) -> io::Result<SystemTime> {
        unsupported()
    }

    pub fn created(&self) -> io::Result<SystemTime> {
        unsupported()
    }

    /// The owner (`std::os::sumi::fs::MetadataExt`).
    pub fn uid(&self) -> u32 {
        self.uid
    }

    /// The group.
    pub fn gid(&self) -> u32 {
        self.gid
    }

    /// The mode bits (`sumi_proto::MODE_BITS`).
    pub fn mode(&self) -> u32 {
        u32::from(self.mode)
    }

    /// The time of the last change in nanoseconds since 1970 (0: the server keeps none).
    pub fn mtime_ns(&self) -> u64 {
        self.mtime_ns
    }
}

impl FilePermissions {
    pub fn readonly(&self) -> bool {
        self.mode & 0o222 == 0
    }

    pub fn set_readonly(&mut self, readonly: bool) {
        if readonly {
            self.mode &= !0o222;
        } else {
            self.mode |= 0o222;
        }
    }

    /// The mode bits (`std::os::sumi::fs::PermissionsExt`).
    pub fn mode(&self) -> u32 {
        u32::from(self.mode)
    }
}

impl FromInner<u32> for FilePermissions {
    /// The bits of `mode` a mode has (`sumi_proto::MODE_BITS`); the rest are dropped.
    fn from_inner(mode: u32) -> FilePermissions {
        FilePermissions {
            // At most MODE_BITS: fits.
            mode: (mode & u32::from(MODE_BITS)) as u16,
        }
    }
}

impl FileTimes {
    pub fn set_accessed(&mut self, _t: SystemTime) {}

    pub fn set_modified(&mut self, t: SystemTime) {
        self.modified = Some(t);
    }
}

impl FileType {
    pub fn is_dir(&self) -> bool {
        self.0 == kind::DIR
    }

    pub fn is_file(&self) -> bool {
        self.0 == kind::FILE
    }

    pub fn is_symlink(&self) -> bool {
        false
    }
}

impl ReadDir {
    pub fn dir(&self) -> io::Result<Dir> {
        Dir::open_for_traversal(&self.dir)
    }
}

impl fmt::Debug for ReadDir {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("ReadDir").field(&self.dir).finish()
    }
}

impl Iterator for ReadDir {
    type Item = io::Result<DirEntry>;

    fn next(&mut self) -> Option<io::Result<DirEntry>> {
        let (name, kind) = self.entries.next()?;
        Some(Ok(DirEntry {
            dir: self.dir.clone(),
            name,
            kind,
        }))
    }
}

impl DirEntry {
    pub fn path(&self) -> PathBuf {
        self.dir.join(self.file_name())
    }

    pub fn file_name(&self) -> OsString {
        OsString::from_vec(self.name.clone())
    }

    pub fn metadata(&self) -> io::Result<FileAttr> {
        stat(&self.path())
    }

    pub fn file_type(&self) -> io::Result<FileType> {
        Ok(FileType(self.kind))
    }
}

impl OpenOptions {
    pub fn new() -> OpenOptions {
        OpenOptions {
            nofollow: false,
            read: false,
            write: false,
            append: false,
            truncate: false,
            create: false,
            create_new: false,
            mode: u32::from(ns::CREATE_MODE),
        }
    }

    pub fn read(&mut self, read: bool) {
        self.read = read;
    }
    pub fn write(&mut self, write: bool) {
        self.write = write;
    }
    pub fn append(&mut self, append: bool) {
        self.append = append;
    }
    pub fn truncate(&mut self, truncate: bool) {
        self.truncate = truncate;
    }
    pub fn create(&mut self, create: bool) {
        self.create = create;
    }
    pub fn create_new(&mut self, create_new: bool) {
        self.create_new = create_new;
    }
    pub fn nofollow(&mut self, nofollow: bool) {
        self.nofollow = nofollow;
    }
    /// The mode of a file that `create` makes (`0o644` unless set); the server keeps the
    /// permission bits (`0o777`) of it.
    pub fn mode(&mut self, mode: u32) {
        self.mode = mode;
    }

    /// The `Open` flags, or `InvalidInput` for what Unix refuses (see the module docs).
    fn flags(&self) -> io::Result<u32> {
        let writes = self.write || self.append;
        if !self.read && !writes {
            return Err(io::const_error!(
                io::ErrorKind::InvalidInput,
                "an open needs read, write or append"
            ));
        }
        if !writes && (self.truncate || self.create || self.create_new) {
            return Err(io::const_error!(
                io::ErrorKind::InvalidInput,
                "create or truncate without write or append"
            ));
        }
        if self.append && self.truncate && !self.create_new {
            return Err(io::const_error!(
                io::ErrorKind::InvalidInput,
                "append and truncate together"
            ));
        }
        let mut flags = 0;
        if writes {
            flags |= WRITE;
        }
        if self.create_new {
            flags |= CREATE | EXCLUSIVE;
        } else {
            if self.create {
                flags |= CREATE;
            }
            if self.truncate {
                flags |= TRUNCATE;
            }
        }
        Ok(flags)
    }
}

fn not_for_writing() -> io::Error {
    io::const_error!(
        io::ErrorKind::PermissionDenied,
        "the file was not opened for writing"
    )
}

/// `Unsupported` from a directory's `Stat`, or any failure of it: zeros (see the module docs).
fn dir_stat(conn: &OwnedHandle) -> Option<StatReply> {
    ns::stat(conn.sys()).ok()
}

impl File {
    pub fn open(path: &Path, opts: &OpenOptions) -> io::Result<File> {
        let flags = opts.flags()?;
        let resolved = ns::resolve(path.as_os_str().as_bytes())?;
        // At most `MODE_BITS`: fits. The server keeps the permission bits of it.
        let mode = (opts.mode & u32::from(MODE_BITS)) as u16;
        let (conn, kind) = ns::open_flags_mode(&resolved, flags, mode)?;
        let mut file = File::from_conn(conn, kind);
        file.path = Some(resolved);
        file.writable = flags & WRITE != 0;
        file.append = opts.append;
        Ok(file)
    }

    fn from_conn(conn: OwnedHandle, kind: u32) -> File {
        File {
            conn,
            kind,
            path: None,
            writable: false,
            append: false,
            state: Mutex::new(FileState {
                offset: 0,
                scratch: Vec::new(),
                write_scratch: Vec::new(),
            }),
        }
    }

    /// The file connection, which the caller owns from now on (for `Stdio::from`: the child
    /// gets it as `fd:N:file`).
    pub(crate) fn into_handle(self) -> OwnedHandle {
        self.conn
    }

    fn state(&self) -> crate::sync::MutexGuard<'_, FileState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn file_attr(&self) -> io::Result<FileAttr> {
        let _one_at_a_time = self.state();
        let stat = match self.kind {
            kind::FILE => Some(ns::stat(self.conn.sys())?),
            kind::DIR => dir_stat(&self.conn),
            _ => None,
        };
        Ok(FileAttr::new(self.kind, stat))
    }

    pub fn fsync(&self) -> io::Result<()> {
        if !self.writable {
            return Ok(());
        }
        let _one_at_a_time = self.state();
        ns::sync(self.conn.sys())
    }

    pub fn datasync(&self) -> io::Result<()> {
        self.fsync()
    }

    pub fn lock(&self) -> io::Result<()> {
        unsupported()
    }

    pub fn lock_shared(&self) -> io::Result<()> {
        unsupported()
    }

    pub fn try_lock(&self) -> Result<(), TryLockError> {
        Err(TryLockError::Error(io::Error::UNSUPPORTED_PLATFORM))
    }

    pub fn try_lock_shared(&self) -> Result<(), TryLockError> {
        Err(TryLockError::Error(io::Error::UNSUPPORTED_PLATFORM))
    }

    pub fn unlock(&self) -> io::Result<()> {
        unsupported()
    }

    /// `set_len`: the file is cut or grown to `size` (`SetSize`).
    pub fn truncate(&self, size: u64) -> io::Result<()> {
        if !self.writable {
            return Err(not_for_writing());
        }
        let _one_at_a_time = self.state();
        ns::set_size(self.conn.sys(), size)
    }

    fn not_a_directory(&self) -> io::Result<()> {
        if self.kind == kind::DIR {
            return Err(io::const_error!(
                io::ErrorKind::IsADirectory,
                "a directory is not read or written as a file",
            ));
        }
        Ok(())
    }

    /// Reads at the file's offset (at most 32 KiB) and moves the offset on.
    pub fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        self.not_a_directory()?;
        let mut state = self.state();
        let FileState {
            offset, scratch, ..
        } = &mut *state;
        if scratch.is_empty() {
            scratch.try_reserve_exact(ns::READ_REPLY_MAX)?;
            scratch.resize(ns::READ_REPLY_MAX, 0);
        }
        let n = ns::read_at(self.conn.sys(), *offset, buf, scratch)?;
        *offset += n as u64;
        Ok(n)
    }

    pub fn read_vectored(&self, bufs: &mut [IoSliceMut<'_>]) -> io::Result<usize> {
        io::default_read_vectored(|buf| self.read(buf), bufs)
    }

    pub fn is_read_vectored(&self) -> bool {
        false
    }

    pub fn read_buf(&self, cursor: BorrowedCursor<'_, u8>) -> io::Result<()> {
        io::default_read_buf(|buf| self.read(buf), cursor)
    }

    /// Writes at the file's offset (at the end for append: its size first) at most 32 KiB,
    /// and moves the offset past what was written.
    pub fn write(&self, buf: &[u8]) -> io::Result<usize> {
        self.not_a_directory()?;
        if !self.writable {
            return Err(not_for_writing());
        }
        let mut state = self.state();
        let at = if self.append {
            ns::stat(self.conn.sys())?.size
        } else {
            state.offset
        };
        let FileState { write_scratch, .. } = &mut *state;
        if write_scratch.is_empty() {
            write_scratch.try_reserve_exact(ns::WRITE_REQUEST_MAX)?;
            write_scratch.resize(ns::WRITE_REQUEST_MAX, 0);
        }
        let n = ns::write_at(self.conn.sys(), at, buf, write_scratch)?;
        state.offset = at + n as u64;
        Ok(n)
    }

    pub fn write_vectored(&self, bufs: &[IoSlice<'_>]) -> io::Result<usize> {
        io::default_write_vectored(|buf| self.write(buf), bufs)
    }

    pub fn is_write_vectored(&self) -> bool {
        false
    }

    pub fn flush(&self) -> io::Result<()> {
        Ok(())
    }

    pub fn seek(&self, pos: SeekFrom) -> io::Result<u64> {
        let end = match pos {
            SeekFrom::End(_) => Some(self.file_attr()?.size),
            _ => None,
        };
        let mut state = self.state();
        let new = match (pos, end) {
            (SeekFrom::Start(n), _) => Some(n),
            (SeekFrom::Current(d), _) => state.offset.checked_add_signed(d),
            (SeekFrom::End(d), Some(end)) => end.checked_add_signed(d),
            (SeekFrom::End(_), None) => None,
        };
        let new = new.ok_or(io::const_error!(
            io::ErrorKind::InvalidInput,
            "a seek to a negative or overflowing position",
        ))?;
        state.offset = new;
        Ok(new)
    }

    pub fn size(&self) -> Option<io::Result<u64>> {
        Some(self.file_attr().map(|a| a.size))
    }

    pub fn tell(&self) -> io::Result<u64> {
        Ok(self.state().offset)
    }

    pub fn duplicate(&self) -> io::Result<File> {
        unsupported()
    }

    /// Sets the mode of the path the file was opened by (`SetMode`).
    pub fn set_permissions(&self, perm: FilePermissions) -> io::Result<()> {
        match &self.path {
            Some(path) => set_mode(path, perm.mode),
            None => unsupported(),
        }
    }

    /// Sets the file's modification time (`SetTimes`; see the module docs). Nothing is sent
    /// for `times` without one.
    pub fn set_times(&self, times: FileTimes) -> io::Result<()> {
        let Some(modified) = times.modified else {
            return Ok(());
        };
        // A `SystemTime` is never before 1970 here (`sub_time` cannot fail).
        let since = modified.sub_time(&UNIX_EPOCH).unwrap_or_default();
        // `SET_TIMES_NOW` (`u64::MAX`) is not a time: the last one a file can keep is just before.
        let mtime_ns = u64::try_from(since.as_nanos())
            .ok()
            .filter(|&ns| ns != SET_TIMES_NOW)
            .ok_or(io::const_error!(
                io::ErrorKind::InvalidInput,
                "a time past the last a file can keep (in 2554)",
            ))?;
        let _one_at_a_time = self.state();
        ns::set_times(self.conn.sys(), mtime_ns)
    }

    /// Sets the file's modification time to the server's time now
    /// (`std::os::sumi::fs::FileExt::set_modified_now`; `SET_TIMES_NOW`).
    pub fn set_modified_now(&self) -> io::Result<()> {
        let _one_at_a_time = self.state();
        ns::set_times(self.conn.sys(), SET_TIMES_NOW)
    }
}

impl DirBuilder {
    pub fn new() -> DirBuilder {
        DirBuilder { mode: DIR_MODE }
    }

    /// The mode of the directories it makes (`std::os::sumi::fs::DirBuilderExt`).
    pub fn set_mode(&mut self, mode: u32) {
        self.mode = FilePermissions::from_inner(mode).mode;
    }

    pub fn mkdir(&self, p: &Path) -> io::Result<()> {
        let (dir, name) = parent(p)?;
        let mode = self.mode;
        ns::status_request(dir.sys(), |b| Mkdir { path: &name, mode }.encode(b))
    }
}

impl fmt::Debug for File {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("File")
            .field("conn", &self.conn.raw())
            .field("kind", &self.kind)
            .finish()
    }
}

/// `p` resolved, split into the directory that holds it and its last name: `InvalidInput`
/// for the root itself.
fn split(p: &str) -> io::Result<(&str, &str)> {
    match p.rfind('/') {
        Some(i) if i + 1 < p.len() => Ok((&p[..i], &p[i + 1..])),
        _ => Err(io::const_error!(
            io::ErrorKind::InvalidInput,
            "the root of the namespace has no name to change"
        )),
    }
}

/// The directory that holds `p` (opened) and `p`'s last name.
fn parent(p: &Path) -> io::Result<(OwnedHandle, String)> {
    let full = ns::resolve(p.as_os_str().as_bytes())?;
    let (dir, name) = split(&full)?;
    let (conn, node) = ns::open_resolved(dir)?;
    if node != kind::DIR {
        return Err(io::const_error!(
            io::ErrorKind::NotADirectory,
            "not a directory"
        ));
    }
    Ok((conn, name.to_string()))
}

/// Sets the mode of the resolved `path` (`SetMode` on the directory that holds it).
fn set_mode(path: &str, mode: u16) -> io::Result<()> {
    let (dir, name) = split(path)?;
    let (conn, node) = ns::open_resolved(dir)?;
    if node != kind::DIR {
        return Err(io::const_error!(
            io::ErrorKind::NotADirectory,
            "not a directory"
        ));
    }
    ns::status_request(conn.sys(), |b| SetMode { path: name, mode }.encode(b))
}

pub fn readdir(p: &Path) -> io::Result<ReadDir> {
    let (conn, node) = ns::open(p.as_os_str().as_bytes())?;
    if node != kind::DIR {
        return Err(io::const_error!(
            io::ErrorKind::NotADirectory,
            "not a directory"
        ));
    }
    let entries = ns::read_dir(conn.sys())?;
    Ok(ReadDir {
        dir: Arc::new(p.to_path_buf()),
        entries: entries.into_iter(),
    })
}

/// Removes the name `p` (`Unlink`), after checking it is a directory (`dir`) or not.
fn remove(p: &Path, dir: bool) -> io::Result<()> {
    let is_dir = stat(p)?.kind == kind::DIR;
    match (dir, is_dir) {
        (false, true) => {
            return Err(io::const_error!(
                io::ErrorKind::IsADirectory,
                "a directory is removed with remove_dir"
            ));
        }
        (true, false) => {
            return Err(io::const_error!(
                io::ErrorKind::NotADirectory,
                "not a directory"
            ));
        }
        _ => {}
    }
    let (conn, name) = parent(p)?;
    ns::status_request(conn.sys(), |b| Unlink { path: &name }.encode(b))
}

pub fn unlink(p: &Path) -> io::Result<()> {
    remove(p, false)
}

pub fn rmdir(p: &Path) -> io::Result<()> {
    remove(p, true)
}

/// Renames `old` to `new` on the deepest directory that holds both (see the module docs).
pub fn rename(old: &Path, new: &Path) -> io::Result<()> {
    let old = ns::resolve(old.as_os_str().as_bytes())?;
    let new = ns::resolve(new.as_os_str().as_bytes())?;
    // Both are absolute and canonical: compare the directories above each, name by name.
    let (old_dir, _) = split(&old)?;
    let (new_dir, _) = split(&new)?;
    let a: Vec<&str> = old_dir.split('/').filter(|c| !c.is_empty()).collect();
    let b: Vec<&str> = new_dir.split('/').filter(|c| !c.is_empty()).collect();
    let common = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let mut dir = String::new();
    for c in &a[..common] {
        dir.push('/');
        dir.push_str(c);
    }
    // Below the common directory: what is left of each path, without its leading `/`.
    let rest = |p: &str| p[dir.len()..].trim_start_matches('/').to_string();
    let (from, to) = (rest(&old), rest(&new));
    let (conn, node) = ns::open_resolved(&dir)?;
    if node != kind::DIR {
        return Err(io::const_error!(
            io::ErrorKind::NotADirectory,
            "not a directory"
        ));
    }
    let renamed = ns::status_request(conn.sys(), |b| {
        Rename {
            from: &from,
            to: &to,
        }
        .encode(b)
    });
    match renamed {
        Err(e) if e.kind() == io::ErrorKind::Unsupported => Err(io::const_error!(
            io::ErrorKind::CrossesDevices,
            "a rename across servers"
        )),
        other => other,
    }
}

pub fn rename_noreplace(_old: &Path, _new: &Path) -> io::Result<()> {
    unsupported()
}

pub fn set_perm(p: &Path, perm: FilePermissions) -> io::Result<()> {
    let full = ns::resolve(p.as_os_str().as_bytes())?;
    set_mode(&full, perm.mode)
}

pub fn set_perm_nofollow(p: &Path, perm: FilePermissions) -> io::Result<()> {
    set_perm(p, perm)
}

pub fn set_times(_p: &Path, _times: FileTimes) -> io::Result<()> {
    unsupported()
}

pub fn set_times_nofollow(_p: &Path, _times: FileTimes) -> io::Result<()> {
    unsupported()
}

pub fn readlink(_p: &Path) -> io::Result<PathBuf> {
    Err(io::const_error!(
        io::ErrorKind::InvalidInput,
        "Sumi has no links"
    ))
}

pub fn symlink(_original: &Path, _link: &Path) -> io::Result<()> {
    unsupported()
}

pub fn link(_src: &Path, _dst: &Path) -> io::Result<()> {
    unsupported()
}

/// The kind, size, owner, mode and time of the node at `p` (see the module docs).
pub fn stat(p: &Path) -> io::Result<FileAttr> {
    let (conn, node) = ns::open(p.as_os_str().as_bytes())?;
    let stat = match node {
        kind::FILE => Some(ns::stat(conn.sys())?),
        kind::DIR => dir_stat(&conn),
        _ => None,
    };
    Ok(FileAttr::new(node, stat))
}

pub fn lstat(p: &Path) -> io::Result<FileAttr> {
    stat(p)
}

pub fn canonicalize(p: &Path) -> io::Result<PathBuf> {
    let path = ns::resolve(p.as_os_str().as_bytes())?;
    Ok(PathBuf::from(OsString::from_vec(path.into_bytes())))
}

/// `fs::copy`: the bytes, then the source's mode, if its server keeps one (`/boot` gives 0,
/// which would leave the copy unreadable: the copy keeps the mode it was made with).
pub fn copy(from: &Path, to: &Path) -> io::Result<u64> {
    let mut reader = crate::fs::File::open(from)?;
    let metadata = reader.metadata()?;
    if !metadata.is_file() {
        return Err(crate::sys::fs::common::NOT_FILE_ERROR);
    }
    let mut writer = crate::fs::File::create(to)?;
    let copied = io::copy(&mut reader, &mut writer)?;
    writer.flush()?;
    let perm = metadata.permissions();
    if perm.as_inner().mode != 0 {
        writer.set_permissions(perm)?;
    }
    Ok(copied)
}
