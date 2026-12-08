//! `std::env::current_dir` and the path lists of `PATH`. The working directory is a path
//! string in the process's own namespace (consoles spec §11.2), from the start-up message
//! (`startup.rs`). `set_current_dir` resolves the new one lexically against the old (`..`
//! never goes on the wire: plan 7b Review Focus 4) and keeps it once an open says it names a
//! directory. Path lists are split and joined on `:`, as on Unix.

use crate::ffi::{OsStr, OsString};
use crate::os::sumi::ffi::{OsStrExt, OsStringExt};
use crate::path::{self, Path, PathBuf};
use crate::sys::pal::{ns, startup, unsupported};
use crate::{fmt, io, iter, slice};

const PATH_SEPARATOR: u8 = b':';

pub fn getcwd() -> io::Result<PathBuf> {
    Ok(PathBuf::from(OsString::from_vec(startup::cwd())))
}

pub fn chdir(p: &path::Path) -> io::Result<()> {
    let path = ns::resolve(p.as_os_str().as_bytes())?;
    let (_conn, kind) = ns::open_resolved(&path)?;
    if kind != sumi_proto::kind::DIR {
        return Err(io::const_error!(
            io::ErrorKind::NotADirectory,
            "not a directory"
        ));
    }
    startup::set_cwd(path.into_bytes());
    Ok(())
}

// This can't just be `impl Iterator` because that requires `'a` to be live on
// drop (see #146045).
pub type SplitPaths<'a> = iter::Map<
    slice::Split<'a, u8, impl FnMut(&u8) -> bool + 'static>,
    impl FnMut(&[u8]) -> PathBuf + 'static,
>;

#[define_opaque(SplitPaths)]
pub fn split_paths(unparsed: &OsStr) -> SplitPaths<'_> {
    fn is_separator(&b: &u8) -> bool {
        b == PATH_SEPARATOR
    }

    fn into_pathbuf(part: &[u8]) -> PathBuf {
        PathBuf::from(OsStr::from_bytes(part))
    }

    unparsed.as_bytes().split(is_separator).map(into_pathbuf)
}

pub type SplitPathsRef<'a> = iter::Map<
    slice::Split<'a, u8, impl FnMut(&u8) -> bool + 'static>,
    impl FnMut(&[u8]) -> &'_ Path + 'static,
>;

pub fn split_paths_ref(unparsed: &OsStr) -> Option<SplitPathsRef<'_>> {
    #[define_opaque(SplitPathsRef)]
    fn split_paths_ref(unparsed: &OsStr) -> SplitPathsRef<'_> {
        fn is_separator(&b: &u8) -> bool {
            b == PATH_SEPARATOR
        }

        fn into_path(part: &[u8]) -> &Path {
            Path::new(OsStr::from_bytes(part))
        }

        unparsed.as_bytes().split(is_separator).map(into_path)
    }

    Some(split_paths_ref(unparsed))
}

#[derive(Debug)]
pub struct JoinPathsError;

pub fn join_paths<I, T>(paths: I) -> Result<OsString, JoinPathsError>
where
    I: Iterator<Item = T>,
    T: AsRef<OsStr>,
{
    let mut joined = Vec::new();

    for (i, path) in paths.enumerate() {
        let path = path.as_ref().as_bytes();
        if i > 0 {
            joined.push(PATH_SEPARATOR)
        }
        if path.contains(&PATH_SEPARATOR) {
            return Err(JoinPathsError);
        }
        joined.extend_from_slice(path);
    }
    Ok(OsStringExt::from_vec(joined))
}

impl fmt::Display for JoinPathsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "path segment contains separator `{}`",
            char::from(PATH_SEPARATOR)
        )
    }
}

impl crate::error::Error for JoinPathsError {}

pub fn current_exe() -> io::Result<PathBuf> {
    unsupported()
}

pub fn temp_dir() -> PathBuf {
    crate::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"))
}

pub fn home_dir() -> Option<PathBuf> {
    crate::env::var_os("HOME").map(PathBuf::from)
}
