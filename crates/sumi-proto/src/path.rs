//! Paths (spec §10.3): UTF-8, at most [`PATH_MAX`] bytes, components separated by `/`, each
//! 1 to [`NAME_MAX`] bytes without NUL, and never `.` or `..` (a connection to a directory can
//! never climb above it). A path given to a view's root may start with one `/`. Empty
//! components (`a//b`), a trailing `/` and `.`/`..` are [`BAD_PATH`].
//!
//! The empty path (and `/`, where a leading slash is allowed) names the node itself: it has no
//! components. [`check_nonempty`] is for uses that must name something below.
//!
//! A program's own paths may be relative and hold `.` and `..`: [`join_normalised`] resolves
//! them against its working directory, lexically, into a path these rules accept, so neither
//! ever goes on the wire.

use alloc::string::String;
use alloc::vec::Vec;

use crate::{BAD_PATH, NAME_MAX, PATH_MAX, Status};

/// The components of a checked path, in order.
#[derive(Clone, Debug)]
pub struct Components<'a> {
    /// What is left: empty, or components joined by single slashes.
    rest: &'a str,
}

impl<'a> Components<'a> {
    /// What is left of the path: its remaining components joined by `/`, without a leading
    /// slash (empty once every component has been taken).
    pub fn as_str(&self) -> &'a str {
        self.rest
    }

    /// Whether no component is left.
    pub fn is_empty(&self) -> bool {
        self.rest.is_empty()
    }
}

impl<'a> Iterator for Components<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<&'a str> {
        if self.rest.is_empty() {
            return None;
        }
        let (first, rest) = self.rest.split_once('/').unwrap_or((self.rest, ""));
        self.rest = rest;
        Some(first)
    }
}

/// Checks `path` against the rules above; its components. A leading `/` is allowed only if
/// `allow_leading_slash`; the empty path is allowed (it has no components).
pub fn check(path: &str, allow_leading_slash: bool) -> Result<Components<'_>, Status> {
    if path.len() > PATH_MAX {
        return Err(BAD_PATH);
    }
    let rest = match path.strip_prefix('/') {
        Some(_) if !allow_leading_slash => return Err(BAD_PATH),
        Some(rest) => rest,
        None => path,
    };
    if !rest.is_empty() {
        // One step per component; each consumes at least one byte.
        for name in rest.split('/') {
            check_name(name)?;
        }
    }
    Ok(Components { rest })
}

/// [`check`], for uses that must name something below the node: the empty path (and `/`) is
/// [`BAD_PATH`] too.
pub fn check_nonempty(path: &str, allow_leading_slash: bool) -> Result<Components<'_>, Status> {
    let components = check(path, allow_leading_slash)?;
    if components.is_empty() {
        return Err(BAD_PATH);
    }
    Ok(components)
}

/// [`check`] on bytes off the wire: invalid UTF-8 is [`BAD_PATH`] too.
pub fn check_bytes(path: &[u8], allow_leading_slash: bool) -> Result<Components<'_>, Status> {
    let path = core::str::from_utf8(path).map_err(|_| BAD_PATH)?;
    check(path, allow_leading_slash)
}

/// Checks that `name` is one valid component: 1 to [`NAME_MAX`] bytes, no `/` or NUL, not `.`
/// or `..`.
pub fn check_name(name: &str) -> Result<(), Status> {
    let fits = (1..=NAME_MAX).contains(&name.len());
    if !fits || name == "." || name == ".." || name.bytes().any(|b| b == b'/' || b == 0) {
        return Err(BAD_PATH);
    }
    Ok(())
}

/// Resolves `path` lexically against the working directory `cwd` (absolute): an absolute
/// `path` is taken as given, a relative one is appended to `cwd`; then empty components and
/// `.` are dropped and `..` removes the component before it, stopping at the root (`..` of `/`
/// is `/`), as a shell does. The result is absolute and passes [`check`] (with its leading
/// slash), so it never holds `.` or `..` (plan 7b Review Focus 4).
///
/// [`BAD_PATH`] if `cwd` is not absolute, `path` is empty, a component is longer than
/// [`NAME_MAX`] or holds a NUL (even one a later `..` removes), or the result is longer than
/// [`PATH_MAX`]. Nothing is looked up: a `..` after a name that is not a directory still
/// removes it.
pub fn join_normalised(cwd: &str, path: &str) -> Result<String, Status> {
    if !cwd.starts_with('/') || path.is_empty() {
        return Err(BAD_PATH);
    }
    let base = if path.starts_with('/') { "" } else { cwd };
    let mut parts: Vec<&str> = Vec::new();
    // One step per `/`-separated piece of the two inputs: bounded by their lengths.
    for part in base.split('/').chain(path.split('/')) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            name => {
                check_name(name)?;
                parts.push(name);
            }
        }
    }
    let mut out = String::new();
    if parts.is_empty() {
        out.push('/');
    }
    for name in parts {
        if out.len() + 1 + name.len() > PATH_MAX {
            return Err(BAD_PATH);
        }
        out.push('/');
        out.push_str(name);
    }
    check(&out, true)?;
    Ok(out)
}
