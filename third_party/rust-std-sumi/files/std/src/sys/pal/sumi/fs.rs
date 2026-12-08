//! `std::fs`, the read side (plan 7b Task 6; plan 7d adds writing with `ramfsd`): files and
//! directories through the namespace (`ns.rs`): a path is resolved against the working
//! directory and opened from the root of the process's view; a file connection speaks the
//! file protocol (`Stat`, `Read`), a directory connection `ReadDir`.
//!
//! - `File::open` opens for reading only: any write, append, truncate or create option is
//!   `Unsupported` before anything is opened. A `File` keeps its offset; its reads are `Read`s
//!   of at most 32 KiB at that offset, one at a time (its lock).
//! - Metadata (`stat`) opens the path and asks the node: the kind comes with the open's answer
//!   (`OnOpen`), the size from `Stat` for a file (a directory or a service has size 0). There
//!   are no permissions to speak of yet (read-only), no times, no links.
//! - `read_dir` reads the whole listing when it opens the directory (a page of at most 8 KiB
//!   per `ReadDir`).
//! - `canonicalize` is the lexical resolution (`sumi_proto::path::join_normalised`): Sumi has no
//!   links, so it names the same node.

use sumi_proto::kind;

use crate::ffi::OsString;
use crate::fmt;
use crate::fs::TryLockError;
use crate::io::{self, BorrowedCursor, IoSlice, IoSliceMut, SeekFrom};
use crate::os::sumi::ffi::{OsStrExt, OsStringExt};
use crate::path::{Path, PathBuf};
use crate::sync::{Arc, Mutex, PoisonError};
pub use crate::sys::fs::common::{Dir, ExtraHomeDirs, ExtraMediaDirs, copy, exists};
use crate::sys::pal::handle::OwnedHandle;
use crate::sys::pal::ns;
use crate::sys::time::SystemTime;
use crate::sys::unsupported;

/// An open file (or directory, or service) connection.
pub struct File {
    conn: OwnedHandle,
    /// The node's kind (`sumi_proto::kind`).
    kind: u32,
    /// The offset of the next read, and the buffer replies are read into (made on the first
    /// read). Requests on the connection are made under this lock, one at a time.
    state: Mutex<FileState>,
}

struct FileState {
    offset: u64,
    scratch: Vec<u8>,
}

#[derive(Clone)]
pub struct FileAttr {
    size: u64,
    kind: u32,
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
    /// Any option that would write (write, append, truncate, create, create new).
    writes: bool,
}

#[derive(Copy, Clone, Debug, Default)]
pub struct FileTimes {}

/// Every file is read-only until plan 7d.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct FilePermissions {
    readonly: bool,
}

/// A node's kind (`sumi_proto::kind`).
#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug)]
pub struct FileType(u32);

#[derive(Debug)]
pub struct DirBuilder {}

impl FileAttr {
    pub fn size(&self) -> u64 {
        self.size
    }

    pub fn perm(&self) -> FilePermissions {
        FilePermissions { readonly: true }
    }

    pub fn file_type(&self) -> FileType {
        FileType(self.kind)
    }

    pub fn modified(&self) -> io::Result<SystemTime> {
        unsupported()
    }

    pub fn accessed(&self) -> io::Result<SystemTime> {
        unsupported()
    }

    pub fn created(&self) -> io::Result<SystemTime> {
        unsupported()
    }
}

impl FilePermissions {
    pub fn readonly(&self) -> bool {
        self.readonly
    }

    pub fn set_readonly(&mut self, readonly: bool) {
        self.readonly = readonly;
    }
}

impl FileTimes {
    pub fn set_accessed(&mut self, _t: SystemTime) {}
    pub fn set_modified(&mut self, _t: SystemTime) {}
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
            writes: false,
        }
    }

    pub fn read(&mut self, _read: bool) {}
    pub fn write(&mut self, write: bool) {
        self.writes |= write;
    }
    pub fn append(&mut self, append: bool) {
        self.writes |= append;
    }
    pub fn truncate(&mut self, truncate: bool) {
        self.writes |= truncate;
    }
    pub fn create(&mut self, create: bool) {
        self.writes |= create;
    }
    pub fn create_new(&mut self, create_new: bool) {
        self.writes |= create_new;
    }
    pub fn nofollow(&mut self, nofollow: bool) {
        self.nofollow = nofollow;
    }
}

/// Writing is plan 7d's (`ramfsd`).
fn read_only() -> io::Error {
    io::const_error!(
        io::ErrorKind::Unsupported,
        "files are read-only on Sumi until writable file systems exist",
    )
}

impl File {
    pub fn open(path: &Path, opts: &OpenOptions) -> io::Result<File> {
        if opts.writes {
            return Err(read_only());
        }
        let (conn, kind) = ns::open(path.as_os_str().as_bytes())?;
        Ok(File::from_conn(conn, kind))
    }

    fn from_conn(conn: OwnedHandle, kind: u32) -> File {
        File {
            conn,
            kind,
            state: Mutex::new(FileState {
                offset: 0,
                scratch: Vec::new(),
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
        let size = if self.kind == kind::FILE {
            let _one_at_a_time = self.state();
            ns::stat(self.conn.sys())?
        } else {
            0
        };
        Ok(FileAttr {
            size,
            kind: self.kind,
        })
    }

    pub fn fsync(&self) -> io::Result<()> {
        Ok(())
    }

    pub fn datasync(&self) -> io::Result<()> {
        Ok(())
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

    pub fn truncate(&self, _size: u64) -> io::Result<()> {
        Err(read_only())
    }

    /// Reads at the file's offset (at most 32 KiB) and moves the offset on.
    pub fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        if self.kind == kind::DIR {
            return Err(io::const_error!(
                io::ErrorKind::IsADirectory,
                "a directory is not read as a file",
            ));
        }
        let mut state = self.state();
        let FileState { offset, scratch } = &mut *state;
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

    pub fn write(&self, _buf: &[u8]) -> io::Result<usize> {
        Err(read_only())
    }

    pub fn write_vectored(&self, _bufs: &[IoSlice<'_>]) -> io::Result<usize> {
        Err(read_only())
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

    pub fn set_permissions(&self, _perm: FilePermissions) -> io::Result<()> {
        Err(read_only())
    }

    pub fn set_times(&self, _times: FileTimes) -> io::Result<()> {
        Err(read_only())
    }
}

impl DirBuilder {
    pub fn new() -> DirBuilder {
        DirBuilder {}
    }

    pub fn mkdir(&self, _p: &Path) -> io::Result<()> {
        Err(read_only())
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

pub fn unlink(_p: &Path) -> io::Result<()> {
    Err(read_only())
}

pub fn rename(_old: &Path, _new: &Path) -> io::Result<()> {
    Err(read_only())
}

pub fn rename_noreplace(_old: &Path, _new: &Path) -> io::Result<()> {
    Err(read_only())
}

pub fn set_perm(_p: &Path, _perm: FilePermissions) -> io::Result<()> {
    Err(read_only())
}

pub fn set_perm_nofollow(_p: &Path, _perm: FilePermissions) -> io::Result<()> {
    Err(read_only())
}

pub fn set_times(_p: &Path, _times: FileTimes) -> io::Result<()> {
    Err(read_only())
}

pub fn set_times_nofollow(_p: &Path, _times: FileTimes) -> io::Result<()> {
    Err(read_only())
}

pub fn rmdir(_p: &Path) -> io::Result<()> {
    Err(read_only())
}

pub fn remove_dir_all(_path: &Path) -> io::Result<()> {
    Err(read_only())
}

pub fn readlink(_p: &Path) -> io::Result<PathBuf> {
    Err(io::const_error!(
        io::ErrorKind::InvalidInput,
        "Sumi has no links"
    ))
}

pub fn symlink(_original: &Path, _link: &Path) -> io::Result<()> {
    Err(read_only())
}

pub fn link(_src: &Path, _dst: &Path) -> io::Result<()> {
    Err(read_only())
}

/// The kind and size of the node at `p` (see the module's notes).
pub fn stat(p: &Path) -> io::Result<FileAttr> {
    let (conn, node) = ns::open(p.as_os_str().as_bytes())?;
    let size = if node == kind::FILE {
        ns::stat(conn.sys())?
    } else {
        0
    };
    Ok(FileAttr { size, kind: node })
}

pub fn lstat(p: &Path) -> io::Result<FileAttr> {
    stat(p)
}

pub fn canonicalize(p: &Path) -> io::Result<PathBuf> {
    let path = ns::resolve(p.as_os_str().as_bytes())?;
    Ok(PathBuf::from(OsString::from_vec(path.into_bytes())))
}
