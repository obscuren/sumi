//! `std::env::vars` and the rest: a process-local copy of the environment the start-up message
//! gave (`startup.rs` hands it over at start), which `set_var` and `remove_var` edit. Order is
//! kept; a key is not empty and holds no `=` and no NUL, as in the start-up message.

pub use super::common::Env;
use crate::ffi::{OsStr, OsString};
use crate::io;
use crate::os::sumi::ffi::OsStrExt;
use crate::sync::{PoisonError, RwLock};

static ENV: RwLock<Vec<(OsString, OsString)>> = RwLock::new(Vec::new());

/// The environment the process was started with.
pub fn init(vars: Vec<(OsString, OsString)>) {
    *ENV.write().unwrap_or_else(PoisonError::into_inner) = vars;
}

pub fn env() -> Env {
    Env::new(ENV.read().unwrap_or_else(PoisonError::into_inner).clone())
}

pub fn getenv(key: &OsStr) -> Option<OsString> {
    let env = ENV.read().unwrap_or_else(PoisonError::into_inner);
    env.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
}

/// # Safety
///
/// `std`'s interface (`env::set_var`); none is needed here: the table is behind a lock and
/// nothing outside `std` reads it.
pub unsafe fn setenv(key: &OsStr, value: &OsStr) -> io::Result<()> {
    let bytes = key.as_bytes();
    if bytes.is_empty() || bytes.iter().any(|&b| b == b'=' || b == 0) {
        return Err(io::const_error!(
            io::ErrorKind::InvalidInput,
            "an environment variable's name is empty or holds `=` or NUL",
        ));
    }
    let mut env = ENV.write().unwrap_or_else(PoisonError::into_inner);
    match env.iter_mut().find(|(k, _)| k == key) {
        Some((_, v)) => *v = value.to_owned(),
        None => env.push((key.to_owned(), value.to_owned())),
    }
    Ok(())
}

/// # Safety
///
/// As [`setenv`].
pub unsafe fn unsetenv(key: &OsStr) -> io::Result<()> {
    ENV.write()
        .unwrap_or_else(PoisonError::into_inner)
        .retain(|(k, _)| k != key);
    Ok(())
}
